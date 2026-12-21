use super::{
    Limits, Receiver,
    parse::{Kind, List, Syntax},
    unions::{self, UNKNOWN},
};

pub(crate) fn types(text: &str) -> Option<Vec<&str>> {
    Some(List::parse_items(text)?.texts())
}

pub fn forall(signature: &str) -> Option<Vec<&str>> {
    let (_, vars) = signature.rsplit_once("forall")?;
    types(vars)
}

pub fn parameters<'a>(signature: &'a str, name: &str) -> Option<Vec<&'a str>> {
    Some(List::declaration_parameters(signature, name)?.texts())
}

// Crystal accepts both `& : T, U -> V` and `& : Proc(T, U, V)`.
pub fn proc_signature(restriction: &str) -> Option<(Vec<&str>, &str)> {
    let ty = Syntax::parse(restriction)?;
    let (inputs, result) = proc_parts(&ty)?;
    Some((
        inputs.iter().map(Syntax::text).collect(),
        result.map_or("", Syntax::text),
    ))
}

pub fn proc_parts<'s, 'a>(
    ty: &'s Syntax<'a>,
) -> Option<(&'s [Syntax<'a>], Option<&'s Syntax<'a>>)> {
    match &ty.kind {
        Kind::Path {
            name: "Proc" | "::Proc",
            args: Some(args),
        } => {
            let (output, inputs) = args.items.split_last()?;
            Some((inputs, Some(output)))
        }
        Kind::Proc { params, result, .. } => Some((&params.items, result.as_deref())),
        Kind::Group(inner) => proc_parts(inner),
        _ => None,
    }
}

pub fn named_field(slot: &str) -> Option<(&str, &str)> {
    if !slot.contains(':') {
        return None;
    }
    let fields = List::parse_items(slot)?;
    let [field] = &*fields.items else { return None };
    match &field.kind {
        Kind::Field { name, ty } => Some((name, ty.text())),
        _ => None,
    }
}

fn tuple(name: &str) -> Option<(&'static str, List<'_>)> {
    if !name.starts_with('{') {
        return None;
    }
    match Syntax::parse(name)?.kind {
        Kind::Tuple(fields) => Some(("Tuple", fields)),
        Kind::NamedTuple(fields) => Some(("NamedTuple", fields)),
        _ => None,
    }
}

pub fn tuple_fields(tuple: &str) -> Option<Vec<&str>> {
    let fields = match Syntax::parse(tuple)?.kind {
        Kind::Tuple(fields)
        | Kind::Path {
            name: "Tuple",
            args: Some(fields),
        } => fields,
        _ => return None,
    };
    fields
        .items
        .iter()
        .all(|field| !matches!(field.kind, Kind::Field { .. } | Kind::Splat(_)))
        .then(|| fields.texts())
}

// Project a destructured write or block parameter after substitution.
// The part after a splat is anchored to the end, independently in each arm.
pub fn destructure(name: &str, pos: usize, count: usize, splat: Option<usize>) -> Option<String> {
    if pos >= count || splat.is_some_and(|i| i >= count) {
        return None;
    }
    let mut result = Vec::new();
    for ty in unions::members(name) {
        if ty == UNKNOWN {
            result.push(UNKNOWN.to_owned());
            continue;
        }
        let fields = tuple_fields(ty)?;
        if let Some(start) = splat {
            let suffix = count.checked_sub(start + 1)?;
            let end = fields.len().checked_sub(suffix)?;
            let rest = fields.get(start..end)?;
            if pos == start {
                result.push(format!("Tuple({})", rest.join(", ")));
                continue;
            }
            let index = if pos < start {
                pos
            } else {
                fields.len() - (count - pos)
            };
            result.push(fields.get(index)?.to_string());
        } else {
            if fields.len() != count {
                return None;
            }
            result.push(fields.get(pos)?.to_string());
        }
    }
    unions::join(result)
}

pub fn application<'s, 'a>(ty: &'s Syntax<'a>) -> Option<(&'a str, &'s List<'a>)> {
    match &ty.kind {
        Kind::Tuple(fields) => Some(("Tuple", fields)),
        Kind::NamedTuple(fields) => Some(("NamedTuple", fields)),
        Kind::Path {
            name,
            args: Some(args),
        } => Some((name, args)),
        Kind::Member {
            owner,
            name,
            args: Some(args),
        } => Some((ty.text().get(..owner.len() + 1 + name.len())?, args)),
        _ => None,
    }
}

// Crystal displays tuples with braces but resolves their methods through
// Tuple or NamedTuple, including when each union member has a different shape.
pub fn base(name: &str) -> &str {
    if name.starts_with('{') {
        return tuple(name).map_or(name, |(base, _)| base);
    }
    if !name.contains('(') && !name.contains("->") {
        return name;
    }
    let Some(ty) = Syntax::parse(name) else {
        return name;
    };
    let mut inner = &ty;
    while let Kind::Nilable(value) | Kind::Metaclass(value) = &inner.kind {
        inner = value;
    }
    if matches!(inner.kind, Kind::Proc { .. }) {
        return "Proc";
    }
    application(inner).map_or(name, |(base, _)| base)
}

impl Receiver {
    // The local body can fill missing fields while the application keeps
    // its own concrete argument types.
    pub fn fill_tuple(&self, paths: &super::Interner, local: &Self) -> Option<Self> {
        let mut result = tuple(&self.name)?.1.texts();
        let inferred = tuple(&local.name)?.1.texts();
        if result.len() != inferred.len() || !result.contains(&UNKNOWN) {
            return None;
        }
        for (slot, value) in result.iter_mut().zip(inferred) {
            if *slot == UNKNOWN {
                *slot = value;
            }
        }
        let name = traced_type!(format!("{{{}}}", result.join(", ")));
        Limits::fits_type(&name).then(|| paths.instance(&name))
    }

    pub fn refines(&self, other: &Self) -> bool {
        let known = unions::members(&other.name);
        known.contains(&UNKNOWN)
            || unions::members(&self.name)
                .into_iter()
                .all(|ty| known.contains(&ty) || known.contains(&base(ty)))
    }
}

// Literal tuples and Tuple(...) share the same generic declaration.
pub fn applied_name(name: String) -> String {
    if let Some((base, fields)) = tuple(&name) {
        return traced_type!(format!("{base}({fields})"));
    }
    name
}

pub fn applied(name: &str) -> Option<(&str, Vec<&str>)> {
    if !name.ends_with(')') {
        return None;
    }
    let syntax = Syntax::parse(name)?;
    let (name, args) = application(&syntax)?;
    Some((name, args.texts()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splat_suffixes_follow_each_tuple_in_a_union() {
        let input = "{Int32, Bool} | Tuple(Int32, Char, Char, String)";
        assert_eq!(destructure(input, 0, 3, Some(1)).as_deref(), Some("Int32"));
        assert_eq!(
            destructure(input, 2, 3, Some(1)).as_deref(),
            Some("Bool | String")
        );
        assert_eq!(destructure("{Int32}", 0, 3, Some(1)), None);
        assert_eq!(destructure("Array(Int32)", 0, 2, None), None);
    }

    #[test]
    fn declaration_parameters_exclude_keywords_and_superclasses() {
        assert_eq!(
            parameters(
                "private abstract class App::Box(T, *U) < Parent(V)",
                "App::Box"
            ),
            Some(vec!["T", "*U"])
        );
        assert_eq!(
            parameters("module Marker(\n T,\n K)", "Marker"),
            Some(vec!["T", "K"])
        );
        assert_eq!(parameters("class Box < Parent(T)", "Box"), None);
        assert_eq!(parameters("class Other(T)", "Box"), None);
        assert_eq!(parameters("class Box(T,", "Box"), None);
    }

    #[test]
    fn arguments_are_borrowed_slots_including_nested_named_fields() {
        let input = r#"NamedTuple(item: Foo::Bar, tags: {value: T | _, other: Array(V?)}, expr: typeof(f("), |")), )"#;
        let (base, fields) = applied(input).unwrap();
        assert_eq!(base, "NamedTuple");
        assert_eq!(fields.len(), 3);
        assert_eq!(named_field(fields[0]), Some(("item", "Foo::Bar")));
        assert_eq!(
            named_field(fields[1]),
            Some(("tags", "{value: T | _, other: Array(V?)}"))
        );
        assert_eq!(
            named_field(fields[2]),
            Some(("expr", r#"typeof(f("), |"))"#))
        );
        assert_eq!(named_field("Foo::Bar"), None);
        assert_eq!(named_field("a: T, b: U"), None);
        assert_eq!(types(" T, *Ts "), Some(vec!["T", "*Ts"]));
        assert_eq!(applied("  Foo.ö(T)"), Some(("Foo.ö", vec!["T"])));
    }

    #[test]
    fn only_literal_tuple_roots_share_the_tuple_declarations() {
        assert_eq!(base("{A, {name: B}}"), "Tuple");
        assert_eq!(base("{item: Hash(K, V)}"), "NamedTuple");
        assert_eq!(base("Array(T)?.class"), "Array");
        assert_eq!(
            applied_name("{ item: T, other: U, }".into()),
            "NamedTuple( item: T, other: U, )"
        );
        for name in ["{A} | {B}", "{A, name: T}", "{foo:}", "{A, Array(B}"] {
            assert_eq!(applied_name(name.into()), name);
            assert_eq!(base(name), name);
        }
        for name in [
            "A | Array(T)",
            "T -> Array(T)",
            "Array(B]",
            "Pair(A,,B)",
            "Map(A, B",
        ] {
            assert_eq!(applied(name), None, "{name}");
        }
    }
}
