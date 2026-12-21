//! Dispatch on union arms in source order. Unions nested in generic
//! arguments and tuple slots belong to those slots.
use super::{
    Interner, Limits, Receiver, TypeRef,
    parse::{self, Kind, List, Syntax},
};

// A missing type has no dispatch target. Preserve it in partial unions
// and generic slots. A trailing '?' still means the type includes Nil.
pub const UNKNOWN: &str = "_";

// Keep each arm's syntax for substitution and binding. Nilable and partial
// types contribute an additional synthetic arm with a canonical spelling.
pub fn arms<'s, 'a>(ty: &'s Syntax<'a>) -> Vec<&'s Syntax<'a>> {
    fn collect<'s, 'a>(ty: &'s Syntax<'a>, result: &mut Vec<&'s Syntax<'a>>) {
        let children = match &ty.kind {
            Kind::Union(arms) => arms,
            Kind::Path {
                name: "Union",
                args: Some(args),
            } if !matches!(
                args.items.first().map(|arg| &arg.kind),
                Some(Kind::Splat(_))
            ) =>
            {
                &args.items
            }
            // Removing proc parentheses would change the next union's
            // precedence. (A -> B)? and A -> B? are different types.
            Kind::Group(inner) if !matches!(inner.kind, Kind::Proc { .. }) => {
                return collect(inner, result);
            }
            Kind::Nilable(inner) => {
                collect(inner, result);
                result.push(&parse::NIL);
                return;
            }
            Kind::Partial(inner) => {
                collect(inner, result);
                result.push(&parse::UNKNOWN);
                return;
            }
            _ => {
                result.push(ty);
                return;
            }
        };
        for child in children {
            collect(child, result);
        }
    }

    let mut result = Vec::new();
    collect(ty, &mut result);
    result
}

fn may_have_arms(name: &str) -> bool {
    name.contains('|')
        || name.ends_with('?')
        || name.starts_with(['(', '~'])
        || name.starts_with("Union(")
}

pub fn members(name: &str) -> Vec<&str> {
    let name = traced_type!(name.trim());
    if name == "?" {
        return vec![UNKNOWN];
    }
    if !may_have_arms(name) {
        return vec![name];
    }
    let Some(ty) = Syntax::parse(name) else {
        // Incomplete annotations cannot safely be split into dispatch arms.
        return vec![name];
    };
    arms(&ty)
        .into_iter()
        .map(|arm| traced_type!(arm.text()))
        .collect()
}

// A missing result is unknown. NoReturn is known to contribute no values.
// Keep a stable order across indexing, control flow, and call site order.
// Spelling-only joins (e.g. for macro text) use Strings. Query joins
// keep the handles themselves, sorted by the same stable spelling order.
struct Arms<T> {
    types: Vec<T>,
    nil: bool,
    bottom: bool,
    unknown: bool,
}

impl<T: AsRef<str>> Arms<T> {
    fn new() -> Self {
        Self {
            types: Vec::new(),
            nil: false,
            bottom: false,
            unknown: false,
        }
    }

    fn add(&mut self, ty: &str, discard_nil: bool, keep: impl Fn(&str) -> T) -> Option<()> {
        if !Limits::fits_type(ty) {
            return None;
        }
        for member in members(ty) {
            match member {
                "" => return None,
                UNKNOWN => self.unknown = true,
                "NoReturn" => self.bottom = true,
                "Nil" => self.nil |= !discard_nil,
                _ => {
                    if let Err(pos) = self.types.binary_search_by(|arm| arm.as_ref().cmp(member)) {
                        self.types.insert(pos, keep(member));
                        if self.types.len() > Limits::UNION_ARMS {
                            Limits::hit("UNION_ARMS");
                            return None;
                        }
                    }
                }
            }
        }
        Some(())
    }

    fn name(self) -> Option<String> {
        let mut names: Vec<&str> = self.types.iter().map(AsRef::as_ref).collect();
        if self.nil {
            if !self.unknown
                && let [one] = names.as_slice()
            {
                return Some(traced_type!(format!("{one}?")));
            }
            names.push("Nil");
        }
        if names.is_empty() {
            return (self.bottom && !self.unknown).then(|| "NoReturn".into());
        }
        if self.unknown {
            names.push(UNKNOWN);
        }
        let name = names.join(" | ");
        Limits::fits_type(&name).then_some(traced_type!(name))
    }
}

pub struct Results<'a> {
    paths: &'a Interner,
    arms: Arms<TypeRef>,
}

impl<'a> Results<'a> {
    pub fn new(paths: &'a Interner) -> Self {
        Self {
            paths,
            arms: Arms::new(),
        }
    }

    pub fn add(&mut self, ty: &str, discard_nil: bool) -> Option<()> {
        self.arms
            .add(ty, discard_nil, |name| self.paths.typed(name))
    }

    pub fn name(self) -> Option<String> {
        self.arms.name()
    }

    pub fn add_type(&mut self, ty: Option<Receiver>) -> Option<()> {
        match ty {
            None => self.add(UNKNOWN, false),
            Some(ty) if ty.class => self.add(&format!("{}.class", ty.name), false),
            Some(ty) => self
                .arms
                .add(&ty.name, false, |name| self.paths.resolved(&ty.name, name)),
        }
    }

    pub fn finish(mut self) -> Option<Receiver> {
        if !self.arms.nil && !self.arms.unknown && self.arms.types.len() == 1 {
            return Some(Receiver {
                name: self.arms.types.pop()?,
                class: false,
            });
        }
        Some(self.paths.instance(&self.arms.name()?))
    }
}

// Both ordinary and assigning short-circuit operators keep the left
// value on one path and evaluate the right only on the other path.
pub fn logical(
    paths: &Interner,
    lhs: Option<Receiver>,
    and: bool,
    right: impl FnOnce() -> Option<Receiver>,
) -> Option<Receiver> {
    if lhs.as_ref().is_some_and(|ty| ty.class) {
        return if and { right() } else { lhs };
    }
    let mut result = Results::new(paths);
    let mut rhs = false;
    for arm in members(lhs.as_ref().map_or(UNKNOWN, |t| &t.name)) {
        if arm == "NoReturn" {
            result.add(arm, false)?;
            continue;
        }
        let either = matches!(arm, "Bool" | UNKNOWN);
        if either || and == (arm == "Nil") {
            result.add(arm, false)?;
        }
        rhs |= either || and != (arm == "Nil");
    }
    if rhs {
        result.add_type(right())?;
    }
    result.finish()
}

pub fn join(types: impl IntoIterator<Item = impl AsRef<str>>) -> Option<String> {
    let mut result = Arms::new();
    for name in types {
        result.add(name.as_ref(), false, str::to_owned)?;
    }
    result.name()
}

pub fn optional(ty: &str) -> Option<String> {
    join([ty, "Nil"])
}

pub fn non_nil(ty: &str) -> Option<String> {
    let mut result = Arms::new();
    result.add(ty, true, str::to_owned)?;
    result.name()
}

impl Interner {
    pub fn member(&self, name: &str) -> Receiver {
        let name = traced_type!(name);
        match Syntax::instance(name) {
            Some(instance) => self.class(instance),
            None => self.instance(name),
        }
    }
}

impl Receiver {
    pub fn alternatives(&self, paths: &Interner) -> Option<Vec<Self>> {
        if self.class || !may_have_arms(&self.name) {
            return None;
        }
        let arms = members(&self.name);
        (arms.len() > 1).then(|| {
            arms.into_iter()
                .filter(|t| *t != UNKNOWN)
                .map(|name| paths.member(name))
                .collect()
        })
    }

    // Live calls and indexed projections share per-arm dispatch.
    pub fn distribute_call(
        &self,
        paths: &Interner,
        name: &str,
        arity: Option<usize>,
        block: bool,
        mut infer: impl FnMut(&Receiver) -> Option<Receiver>,
    ) -> Option<Receiver> {
        let assertion = !block
            && !self.class
            && name == "not_nil!"
            && matches!(arity, Some(0 | 1))
            && members(&self.name).contains(&"Nil");
        self.distribute(paths, |arm| {
            // The compiler binds R for the primitive Proc#call. The SDK's
            // plain `struct Proc` declaration has no type parameters to bind.
            if !block
                && !arm.class
                && name == "call"
                && let Some((count, result)) = arm.name.proc_result()
            {
                return (arity == Some(count)).then(|| paths.member(&result));
            }
            infer(arm).or_else(|| {
                // Without the prelude, Object returns self and Nil raises.
                assertion.then(|| {
                    if arm.name == "Nil" {
                        paths.member("NoReturn")
                    } else {
                        arm.clone()
                    }
                })
            })
        })
    }

    // Retain the uncertainty of a call whose result is known for only
    // some possible receivers. Never dispatch on the placeholder itself.
    pub fn distribute(
        &self,
        paths: &Interner,
        mut infer: impl FnMut(&Receiver) -> Option<Receiver>,
    ) -> Option<Receiver> {
        if self.name == UNKNOWN {
            return None;
        }
        if self.class || !may_have_arms(&self.name) {
            return infer(self);
        }
        let arms = members(&self.name);
        if arms.len() == 1 {
            return infer(self);
        }
        let mut result = Results::new(paths);
        for arm in arms {
            result.add_type(if arm == UNKNOWN {
                None
            } else {
                infer(&paths.member(arm))
            })?;
        }
        result.finish()
    }
}

// Format only at the editor boundary. Keep full union members for lookup,
// overload ranking, narrowing and rename safety.
pub fn compact(name: String) -> String {
    fn render(ty: &Syntax<'_>, depth: usize) -> Option<String> {
        let text = ty.text();
        if !text.contains('_') || !text.contains('|') {
            return Some(text.to_owned());
        }
        let depth = Limits::descend(depth, "COMPACT_DEPTH")?;
        let child = |t: &Syntax<'_>| render(t, depth);
        let slots = |list: &List<'_>| {
            Some(
                list.items
                    .iter()
                    .map(child)
                    .collect::<Option<Vec<_>>>()?
                    .join(", "),
            )
        };
        Some(match &ty.kind {
            Kind::Union(arms) => {
                let known = arms
                    .iter()
                    .filter(|arm| arm.kind != Kind::Unknown)
                    .map(child)
                    .collect::<Option<Vec<_>>>()?;
                match known.as_slice() {
                    [] => UNKNOWN.to_owned(),
                    _ if known.len() == arms.len() => known.join(" | "),
                    [ty] => format!("~{ty}"),
                    [ty, nil] if nil == "Nil" => format!("~{ty}?"),
                    _ => format!("~({})", known.join(" | ")),
                }
            }
            Kind::Field { name, ty } => format!("{name}: {}", child(ty)?),
            Kind::Path {
                name,
                args: Some(args),
            } => format!("{name}({})", slots(args)?),
            Kind::Member {
                owner,
                name,
                args: Some(args),
            } => format!("{owner}.{name}({})", slots(args)?),
            Kind::Tuple(args) | Kind::NamedTuple(args) => format!("{{{}}}", slots(args)?),
            Kind::Group(inner) => format!("({})", child(inner)?),
            Kind::Nilable(inner) => format!("{}?", child(inner)?),
            Kind::Partial(inner) => format!("~{}", child(inner)?),
            Kind::Metaclass(inner) => format!("{}.class", child(inner)?),
            Kind::Splat(inner) => format!("*{}", child(inner)?),
            Kind::Pointer(inner) => format!("{}*", child(inner)?),
            Kind::StaticArray { element, size } => format!("{}[{}]", child(element)?, child(size)?),
            Kind::Proc {
                params,
                result,
                parens,
            } => {
                let result = match result {
                    Some(value) => Some(child(value)?),
                    None => None,
                };
                parse::proc_label(slots(params)?, result, *parens)
            }
            _ => text.to_owned(),
        })
    }
    if name.contains('_') && name.contains('|') {
        Limits::rendering(|| {
            Syntax::parse(&name)
                .and_then(|ty| render(&ty, Limits::COMPACT_DEPTH))
                .unwrap_or(name)
        })
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattened_arms_preserve_order_and_respect_proc_precedence() {
        assert_eq!(
            members("Union(A, (B | C)?, Array(D | E)) | _"),
            ["A", "B", "C", "Nil", "Array(D | E)", "_"],
        );
        assert_eq!(members("~(Foo | Bar)"), ["Foo", "Bar", "_"]);
        assert_eq!(members("Union(*Ts)"), ["Union(*Ts)"]);
        assert_eq!(members("(A -> B)?"), ["(A -> B)", "Nil"]);
        for ty in ["A -> B?", "(K, V) -> A | B", "A | Array(B", "Union(A, B]"] {
            assert_eq!(members(ty), [ty]);
        }
        let paths = Interner::default();
        let receiver = paths.member("Union(A, B)");
        let choices = receiver.alternatives(&paths).unwrap();
        assert_eq!(
            choices.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["A", "B"]
        );
    }

    #[test]
    fn identical_exits_share_a_handle_and_foreign_tables_preserve_arm_identity() {
        let query = Interner::default();
        let first = Interner::default();
        let other = Interner::default();
        let x = first.instance("Z");
        let y = other.instance("A");
        let mut exits = Results::new(&query);
        exits.add_type(Some(x.clone())).unwrap();
        exits.add_type(Some(x.clone())).unwrap();
        exits.add("NoReturn", false).unwrap();
        let result = exits.finish().unwrap();
        assert!(std::ptr::eq(result.name.as_str(), x.name.as_str()));

        let mut exits = Results::new(&query);
        exits.add_type(Some(x)).unwrap();
        exits.add_type(Some(y)).unwrap();
        exits.add("A | Nil", false).unwrap();
        exits.add_type(None).unwrap();
        let ty = exits.finish().unwrap().name;
        assert_eq!(ty, "A | Z | Nil | _");
        assert_eq!(ty.canonical(true).as_deref(), Some("~(A | Z | Nil)"));
        assert!(first.lookup(&ty).is_none());
        assert!(other.lookup(&ty).is_none());
        assert!(query.lookup(&ty).is_some());
    }

    #[test]
    fn distributing_a_declared_union_keeps_intermediate_types_in_the_query() {
        let index = Interner::default();
        let query = Interner::default();
        let declaration = index.typed("Union(B.class, A, _)");
        let receiver = Receiver {
            name: query.resolved(&declaration, declaration.as_str()),
            class: false,
        };
        assert!(std::ptr::eq(receiver.name.as_str(), declaration.as_str()));
        let result = receiver
            .distribute(&query, |arm| {
                Some(if arm.class {
                    query.instance(&format!("Array({})", arm.name))
                } else {
                    arm.clone()
                })
            })
            .unwrap();
        assert_eq!(result.name, "A | Array(B) | _");
        assert_eq!(
            result.name.canonical(true).as_deref(),
            Some("~(A | Array(B))")
        );
        assert!(index.lookup("Array(B)").is_none());
        assert!(index.lookup(&result.name).is_none());
        assert!(query.lookup(&result.name).is_some());
        assert_eq!(query.member("Array(").name.as_str(), "Array(");
        assert!(query.member("Array(").name.canonical(false).is_none());
    }

    #[test]
    fn unknown_is_distinct_from_nil_and_survives_repeated_joins() {
        assert_eq!(members("_"), ["_"]);
        assert_eq!(join(["_", "A", "A | _"]).unwrap(), "A | _");
        assert_eq!(join(["Nil", "_"]).unwrap(), "Nil | _");
        assert_eq!(join(["A?", "B | _"]).unwrap(), "A | B | Nil | _");
        assert_eq!(non_nil("X | Nil | _").unwrap(), "X | _");
        assert_eq!(join(["Array(A | _)", "B"]).unwrap(), "Array(A | _) | B");
        assert!(join(["_", "NoReturn"]).is_none());
    }

    #[test]
    fn compact_labels_only_abbreviate_partial_unions_in_their_own_slot() {
        for (ty, expected) in [
            ("_", "_"),
            ("Nil | _", "~Nil"),
            ("String | _", "~String"),
            ("String?", "String?"),
            ("A | Nil | _", "~A?"),
            ("A | B | C | _", "~(A | B | C)"),
            ("A | B | Nil | _", "~(A | B | Nil)"),
            ("A.class | _", "~A.class"),
            ("Foo_Bar | Foo_Baz", "Foo_Bar | Foo_Baz"),
            ("Array(A | _) | _", "~Array(~A)"),
            ("Array(Int32 | _) | String", "Array(~Int32) | String"),
            (
                "Hash(Foo::A | B | _, Array(C | _)?)",
                "Hash(~(Foo::A | B), Array(~C)?)",
            ),
            ("{_, A | _, B?} | _", "~{_, ~A, B?}"),
            (
                "{some_key: Foo::A | _, b: Bar?}",
                "{some_key: ~Foo::A, b: Bar?}",
            ),
            (
                "Proc(Int32 | _, String | Nil | _)",
                "Proc(~Int32, ~String?)",
            ),
            ("(A, B | _) -> C | _", "(A, ~B) -> ~C"),
            (
                "NamedTuple(a: A | _, b: {name: B | _})",
                "NamedTuple(a: ~A, b: {name: ~B})",
            ),
            ("Array(Int32 | _", "Array(Int32 | _"),
        ] {
            assert_eq!(compact(ty.into()), expected, "{ty}");
        }
    }

    #[test]
    fn canonical_names_do_not_flatten_generic_arguments() {
        assert_eq!(
            join(["String", "Int32", "String"]).unwrap(),
            "Int32 | String"
        );
        assert_eq!(join(["String?", "NoReturn", "Nil"]).unwrap(), "String?");
        assert_eq!(
            join(["Union(B, A | C?, A)", "B?"]).unwrap(),
            "A | B | C | Nil"
        );
        assert_eq!(join(["(B | A)?", "A"]).unwrap(), "A | B | Nil");
        assert_eq!(
            join(["Array(A | B)", "{String, A | B}"]).unwrap(),
            "Array(A | B) | {String, A | B}"
        );
        assert_eq!(join(["NoReturn"]).unwrap(), "NoReturn");
        assert_eq!(optional("A | B").unwrap(), "A | B | Nil");
        assert_eq!(non_nil("A | B | Nil").unwrap(), "A | B");
        assert_eq!(join(["A", "_"]).unwrap(), "A | _");
        assert!(join(["_"]).is_none());
        assert!(join((0..65).map(|i| format!("A{i}"))).is_none());
    }
}
