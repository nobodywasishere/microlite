//! Instantiate restrictions in the namespace that declared them. A derived
//! class can bind its parent's parameters even if it has no parameters itself.
use super::{Ctx, Receiver, TypeRef, numbers, unions};
use crate::types::generics::{application, proc_parts};
pub(super) use crate::types::generics::{applied, applied_name, base};
use crate::types::parse::{Kind, List, Syntax};
use crate::types::unions::UNKNOWN;
use microlite_index::DeclarationKind;
use microlite_types::Limits;
use microlite_types::traced_type;
use tree_sitter::Node;

/// A single parsed receiver for the entire substitution, including nested
/// parameter occurrences and variadic packs. Keep the source spelling for self.
struct Instantiation<'a> {
    spelling: &'a str,
    syntax: std::cell::OnceCell<Option<Syntax<'a>>>,
}

impl<'a> Instantiation<'a> {
    fn new(spelling: &'a str) -> Self {
        Self {
            spelling,
            syntax: Default::default(),
        }
    }
    fn slots(&self) -> Option<(&'a str, &List<'a>)> {
        if !self.spelling.ends_with(')') {
            return None;
        }
        application(
            self.syntax
                .get_or_init(|| Syntax::parse(self.spelling))
                .as_ref()?,
        )
    }
    fn owner(&self) -> &'a str {
        self.slots()
            .map_or_else(|| base(self.spelling), |(owner, _)| owner)
    }
}

#[derive(Clone)]
pub(super) struct Alias {
    expansion: String,
    recursive: bool,
}

impl Alias {
    // A recursive union exposes its arms to dispatch, but remains a named
    // type inside containers. Expanding Array(Value) again at each use
    // changes its identity and eventually exhausts the substitution budget.
    fn spelling(alias: Option<Self>, path: String, in_slot: bool) -> String {
        alias
            .filter(|a| !(in_slot && a.recursive))
            .map_or(path, |a| a.expansion)
    }
}

pub(super) fn any_part(syntax: &Syntax<'_>, test: &dyn Fn(&Kind<'_>) -> bool) -> bool {
    let child = |ty: &Syntax<'_>| any_part(ty, test);
    test(&syntax.kind)
        || match &syntax.kind {
            Kind::Path {
                args: Some(list), ..
            }
            | Kind::Member {
                args: Some(list), ..
            }
            | Kind::Tuple(list)
            | Kind::NamedTuple(list) => list.items.iter().any(child),
            Kind::Union(arms) => arms.iter().any(child),
            Kind::Group(inner)
            | Kind::Partial(inner)
            | Kind::Pointer(inner)
            | Kind::Metaclass(inner)
            | Kind::Nilable(inner)
            | Kind::Splat(inner)
            | Kind::Field { ty: inner, .. } => child(inner),
            Kind::StaticArray { element, size } => child(element) || child(size),
            Kind::Proc { params, result, .. } => {
                params.items.iter().any(child) || result.as_deref().is_some_and(child)
            }
            _ => false,
        }
}

impl Ctx<'_> {
    pub(super) fn collection_element(&self, target: &Receiver) -> Option<String> {
        if target.class {
            return None;
        }
        let (base, args) = applied(&target.name)?;
        match (base, args.as_slice()) {
            ("Hash", [_, value]) => Some((*value).to_owned()),
            _ => None,
        }
    }

    // A field can itself be a generic type, e.g. Hash(K, V). Substitute
    // individual type arguments, never substrings of unrelated names.
    pub(super) fn substitute(
        &self,
        concrete: Option<&str>,
        scope: &str,
        ty: &str,
        depth: u8,
    ) -> Option<String> {
        self.substitute_in(concrete, scope, ty, depth, &|_| None)
    }

    pub(super) fn substitute_in(
        &self,
        concrete: Option<&str>,
        scope: &str,
        ty: &str,
        depth: u8,
        variable: &dyn Fn(&str) -> Option<String>,
    ) -> Option<String> {
        if !Limits::fits_type(ty) || Limits::generic(depth) {
            return None;
        }
        self.substitute_syntax(
            concrete.map(Instantiation::new).as_ref(),
            scope,
            &Syntax::parse(ty)?,
            depth,
            variable,
            false,
        )
    }

    fn substitute_syntax(
        &self,
        concrete: Option<&Instantiation<'_>>,
        scope: &str,
        syntax: &Syntax<'_>,
        depth: u8,
        variable: &dyn Fn(&str) -> Option<String>,
        in_slot: bool,
    ) -> Option<String> {
        if Limits::generic(depth) {
            return None;
        }
        let ty = syntax.text();
        let sub = |node: &Syntax<'_>| {
            self.substitute_syntax(concrete, scope, node, depth + 1, variable, true)
        };
        let slots = |args: &List<'_>| {
            let mut fields = Vec::new();
            for arg in &args.items {
                let resolved = sub(arg)?;
                if let Some(pack) = resolved.strip_prefix('*')
                    && let Some(parts) = crate::types::generics::tuple_fields(pack)
                {
                    fields.extend(parts.into_iter().map(str::to_owned));
                } else {
                    fields.push(resolved);
                }
            }
            let result = fields.join(", ");
            Limits::fits_type(&result).then_some(result)
        };

        // Method variables shadow same-named class parameters and constants.
        // Their values already belong to the calling namespace.
        if let Some(value) = variable(ty) {
            return Some(value);
        }
        if let Some(arms) = expanded_arms(syntax) {
            let mut result = unions::Results::new(&self.paths);
            for arm in arms {
                let name = self.substitute_syntax(concrete, scope, arm, depth + 1, variable, false);
                result.add(name.as_deref().unwrap_or(UNKNOWN), false)?;
            }
            return result.name();
        }
        match &syntax.kind {
            // Proc parentheses bind the nilable suffix or union to the
            // whole callable. Resolve the types inside without dropping them.
            Kind::Group(inner) => return Some(format!("({})", sub(inner)?)),
            Kind::Proc {
                params,
                result,
                parens,
            } => {
                let result = match result {
                    Some(value) => Some(sub(value)?),
                    None => None,
                };
                return Some(crate::types::parse::proc_label(
                    slots(params)?,
                    result,
                    *parens,
                ));
            }
            Kind::Field { name, ty } => return Some(format!("{name}: {}", sub(ty)?)),
            Kind::Splat(inner) => return Some(format!("*{}", sub(inner)?)),
            Kind::Metaclass(inner) => {
                let value = sub(inner)?;
                // A substituted union needs grouping so .class applies to
                // the whole type, not just its final alternative.
                let name = format!("{value}.class");
                if Syntax::instance(&name).is_none() {
                    return Some(traced_type!(format!("({value}).class")));
                }
                return Some(traced_type!(name));
            }
            Kind::Pointer(inner) => return Some(traced_type!(format!("Pointer({})", sub(inner)?))),
            Kind::StaticArray { element, size } => {
                return Some(traced_type!(format!(
                    "StaticArray({}, {})",
                    sub(element)?,
                    sub(size)?
                )));
            }
            Kind::Tuple(fields) | Kind::NamedTuple(fields) => {
                return Some(traced_type!(format!("{{{}}}", slots(fields)?)));
            }
            _ => {}
        }
        if let Some((head, args)) = application(syntax) {
            // Union(*Types) folds only the variadic part of an instantiation.
            // Crystal predeclares Tuple(*T) before loading the SDK source.
            if head == "Union"
                && let [pack] = &*args.items
                && matches!(pack.kind, Kind::Splat(_))
            {
                let (owner, values) = concrete?.slots()?;
                let start = match (owner, pack.text()) {
                    ("Tuple", "*T") => 0,
                    _ => self.type_parameter(owner, pack.text())?,
                };
                let arms = values.items.get(start..)?;
                if let [pack] = arms
                    && let Some(element) = pack.text().strip_prefix('*')
                {
                    return Some(element.to_owned());
                }
                if arms.is_empty() {
                    return None;
                }
                return Some(
                    unions::join(arms.iter().map(Syntax::text)).unwrap_or_else(|| UNKNOWN.into()),
                );
            }
            return Some(traced_type!(format!(
                "{}({})",
                self.resolve_leaf(scope, head),
                slots(args)?
            )));
        }
        if let Some(concrete) = concrete {
            if matches!(syntax.kind, Kind::SelfTy) {
                return Some(concrete.spelling.to_owned());
            }
            if let Some((i, pack)) = self.parameter_slot(concrete.owner(), ty) {
                // A bare generic supplies no evidence for its parameters.
                let (_, args) = concrete.slots()?;
                if pack {
                    return Some(traced_type!(format!(
                        "Tuple({})",
                        args.items
                            .get(i..)?
                            .iter()
                            .map(Syntax::text)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
                return Some(args.items.get(i)?.text().to_string());
            }
        }
        let path = self.resolve_leaf(scope, ty);
        if let Some(cached) = self.queries.aliases.borrow().get(&path) {
            return Some(Alias::spelling(cached.clone(), path, in_slot));
        }
        // Leave a recursive reference spelled as the alias. Only type
        // inference expands unions and instantiated types. Navigation still targets the alias.
        self.queries.aliases.borrow_mut().insert(path.clone(), None);
        let result = self.queries.dependencies.capture(|| {
            let (owner, target) = self.alias_target(&path)?;
            let expanded = self.substitute(None, owner, target, depth + 1)?;
            let value = Syntax::parse(&expanded)?;
            (application(&value).is_some()
                || any_part(&value, &|k| {
                    matches!(
                        k,
                        Kind::Union(_) | Kind::Nilable(_) | Kind::Partial(_) | Kind::Proc { .. }
                    )
                }))
            .then_some(Alias {
                recursive: any_part(
                    &value,
                    &|k| matches!(k, Kind::Path { name, args: None } if *name == path),
                ),
                expansion: expanded,
            })
        });
        // A shallower substitution may have enough budget to expand this
        // alias. Do not leave the recursion sentinel behind after exhaustion.
        if !result.is_complete() {
            self.queries.aliases.borrow_mut().remove(&path);
        } else if result.value.is_some() {
            self.queries
                .aliases
                .borrow_mut()
                .insert(path.clone(), result.value.clone());
        }
        let alias = self.queries.dependencies.read(result);
        Some(Alias::spelling(alias, path, in_slot))
    }

    /// Retain the binder when a restriction is unchanged. The receiver
    /// already owns the concrete type of self, including its generic slots.
    pub(super) fn specialize_ref(
        &self,
        recv: &Receiver,
        owner: &str,
        ty: &TypeRef,
    ) -> Option<TypeRef> {
        if !owner.is_empty() && ty.is_bare_self() {
            return Some(recv.name.clone());
        }
        let resolved = self.specialize(recv, owner, ty)?;
        Some(self.paths.resolved(ty, &resolved))
    }

    pub(crate) fn specialize(&self, recv: &Receiver, owner: &str, ty: &str) -> Option<String> {
        if owner.is_empty() || !Limits::fits_type(ty) {
            return Some(self.resolve_in(owner, ty));
        }
        let Some(syntax) = Syntax::parse(ty) else {
            return Some(self.resolve_leaf(owner, ty));
        };
        self.specialize_syntax(recv, owner, &syntax)
    }

    fn specialize_syntax(
        &self,
        recv: &Receiver,
        owner: &str,
        syntax: &Syntax<'_>,
    ) -> Option<String> {
        let leaf = match &syntax.kind {
            Kind::Nilable(inner) => &**inner,
            _ => syntax,
        };
        if matches!(leaf.kind, Kind::SelfTy) {
            return if matches!(syntax.kind, Kind::Nilable(_)) {
                unions::optional(&recv.name)
            } else {
                Some(recv.name.to_string())
            };
        }
        if !self.needs_receiver(owner, leaf) {
            return Some(
                self.substitute_syntax(None, owner, syntax, 0, &|_| None, false)
                    .unwrap_or_else(|| self.resolve_leaf(owner, syntax.text())),
            );
        }
        let concrete = self.ancestor(&recv.name, recv.class, owner)?;
        self.substitute_syntax(
            Some(&Instantiation::new(&concrete)),
            owner,
            syntax,
            0,
            &|_| None,
            false,
        )
    }

    fn needs_receiver(&self, owner: &str, syntax: &Syntax<'_>) -> bool {
        match &syntax.kind {
            Kind::Path { name, args: None } => self.type_parameter(owner, name).is_some(),
            Kind::Number(_) | Kind::Unknown | Kind::Member { args: None, .. } => false,
            Kind::Metaclass(inner) => self.needs_receiver(owner, inner),
            _ => true,
        }
    }

    // Keep generic arguments along each superclass or include edge. Both
    // result substitution and overload restrictions need the same binding.
    pub(super) fn as_ancestor(&self, actual: &str, owner: &str) -> Option<String> {
        self.ancestor(actual, false, owner)
    }

    pub(super) fn ancestor(&self, actual: &str, class: bool, owner: &str) -> Option<String> {
        let mut pending = vec![(applied_name(actual.to_owned()), class)];
        let mut seen = Vec::new();
        while let Some((concrete, class)) = pending.pop() {
            let base = base(&concrete);
            if base == owner {
                return Some(concrete);
            }
            if Limits::reached("ANCESTORS", seen.len() >= Limits::ANCESTORS)
                || seen.iter().any(|(s, c)| s == base && *c == class)
            {
                continue;
            }
            seen.push((base.to_string(), class));
            for (_, index) in self.contributing(base) {
                let Some(ids) = index.constants.get(base) else {
                    continue;
                };
                for &i in ids {
                    let d = &index.declarations[i];
                    if let Some(parent) = d.superclass() {
                        pending.push((
                            self.substitute(Some(&concrete), d.owner(), parent, 0)?,
                            class,
                        ));
                    }
                    for mixin in d.mixins(class) {
                        pending.push((self.substitute(Some(&concrete), base, mixin, 0)?, false));
                    }
                }
            }
        }
        None
    }
}

// Most restrictions are single paths. Only collect arms when a node
// can introduce alternatives or a group can expose its inner type.
pub(super) fn expanded_arms<'s, 'a>(ty: &'s Syntax<'a>) -> Option<Vec<&'s Syntax<'a>>> {
    match &ty.kind {
        Kind::Union(_)
        | Kind::Group(_)
        | Kind::Nilable(_)
        | Kind::Partial(_)
        | Kind::Path {
            name: "Union",
            args: Some(_),
        } => {
            let arms = unions::arms(ty);
            // Union(*T) and parenthesized procs stay intact.
            (!matches!(arms.as_slice(), [arm] if arm.text() == ty.text())).then_some(arms)
        }
        _ => None,
    }
}

// Use the same slots to select an overload and to bind its free variables.
// NamedTuple preserves insertion order, but restrictions compare labels.
pub(super) fn match_slots(
    owner: &str,
    actual: &List,
    pattern: &List,
    mut accept: impl FnMut(&Syntax, &Syntax) -> Option<()>,
) -> Option<()> {
    if actual.items.len() != pattern.items.len() {
        return None;
    }
    if owner == "NamedTuple" {
        let mut fields = std::collections::BTreeMap::new();
        for arg in &actual.items {
            let Kind::Field { name, ty } = &arg.kind else {
                return None;
            };
            fields.insert(name.trim_matches('"'), ty);
        }
        for slot in &pattern.items {
            let Kind::Field { name, ty } = &slot.kind else {
                return None;
            };
            accept(fields.remove(name.trim_matches('"'))?, ty)?;
        }
    } else {
        for (arg, param) in actual.items.iter().zip(&pattern.items) {
            accept(arg, param)?;
        }
    }
    Some(())
}

// A restriction can be less specific than the argument, e.g. Array(Array)
// for Array(Array(Int32)). A conflicting type argument is never a match.
pub(super) fn rank(actual: &str, wanted: &str, depth: u8) -> u8 {
    rank_type(actual, wanted, depth, false)
}

fn rank_type(actual: &str, wanted: &str, depth: u8, open: bool) -> u8 {
    let wanted = wanted.trim_start_matches("::");
    if actual == wanted {
        return 4;
    }
    let (Some(actual), Some(wanted)) = (Syntax::parse(actual), Syntax::parse(wanted)) else {
        return 0;
    };
    rank_syntax(&actual, &wanted, depth, open)
}

fn rank_syntax(actual: &Syntax<'_>, wanted: &Syntax<'_>, depth: u8, open: bool) -> u8 {
    let restriction = wanted.text().trim_start_matches("::");
    if actual.text() == restriction {
        return 4;
    }
    if Limits::generic(depth) {
        return 0;
    }
    if let Some(arms) = expanded_arms(wanted)
        && arms.len() > 1
    {
        // A direct arm beats a superclass restriction, but not a
        // dedicated overload for this one type.
        if arms.iter().any(|arm| arm.text() == actual.text()) {
            return 3;
        }
        return u8::from(
            arms.into_iter()
                .any(|part| rank_syntax(actual, part, depth + 1, open) > 0),
        );
    }
    if let Some((args, output)) = proc_parts(actual)
        && let Some((params, result)) = proc_parts(wanted)
    {
        // A Proc's result and argument types are part of its identity.
        // The spelling of the signature does not participate in dispatch.
        if args.len() != params.len() || output.is_some() != result.is_some() {
            return 0;
        }
        let mut score = 4;
        for (arg, param) in args.iter().chain(output).zip(params.iter().chain(result)) {
            if matches!(param.kind, Kind::Unknown) || (open && matches!(arg.kind, Kind::Unknown)) {
                score = 2;
            } else if rank_syntax(arg, param, depth + 1, false) != 4 {
                return 0;
            }
        }
        return score;
    }
    if let Some((base, args)) = application(actual) {
        if restriction == base {
            return 1;
        }
        if let Some((other, params)) = application(wanted)
            && base == other.trim_start_matches("::")
        {
            let mut exact = matches!(base, "Tuple" | "NamedTuple");
            let matched = match_slots(base, args, params, |arg, param| {
                if matches!(param.kind, Kind::Unknown)
                    || (open && matches!(arg.kind, Kind::Unknown))
                {
                    exact = false;
                    return Some(());
                }
                let score = rank_syntax(arg, param, depth + 1, open);
                exact &= score == 4;
                (score > 0).then_some(())
            });
            if matched.is_some() {
                return if exact { 4 } else { 2 };
            }
        }
    }
    let parent = numbers::parent(actual.text());
    if parent == Some(restriction) {
        return 3;
    }
    u8::from(parent.and_then(numbers::parent) == Some(restriction)) * 2
}

impl<'a> Ctx<'a> {
    /// A field declaration provides an example of a concrete receiver, never
    /// a constraint on every call to the generic method. Keep this out of
    /// dispatch, rename and the cached type of the method body.
    pub fn field_specialization(&self, node: Node, ty: &Receiver) -> Option<(String, String)> {
        if ty.class || ty.name.has_unknown_arm() {
            return None;
        }
        self.specialization_example(node, &ty.name)
    }

    pub fn return_specialization(
        &self,
        call: Node<'a>,
        method: &super::Declaration,
    ) -> Option<(String, String)> {
        if method.owner() != self.owner(call) || super::forall::variables(method).is_some() {
            return None;
        }
        if method.return_slot.is_some() {
            // An inferred result can depend on the caller's arguments or
            // block. Only illustrate parameterless reads on the same owner.
            if !method.parameters.is_empty() || method.accepts_block() {
                return None;
            }
            return self.field_specialization(call, &self.receiver(call, 0)?);
        }
        let super::Summary::Named(ty) = method.ty.as_ref()? else {
            return None;
        };
        self.specialization_example(call, ty)
    }

    fn specialization_example(&self, node: Node, ty: &str) -> Option<(String, String)> {
        let owner = self.owner(node);
        let params = self.type_parameters(&owner)?;
        if !super::forall::any_name(ty, |part| params.contains(&part))
            || super::ancestors(node)
                .any(|n| n.kind() == "method_def" && n.child_by_field_name("forall").is_some())
        {
            return None;
        }
        let mut found = None;
        for (_, field) in self.declarations() {
            if !field.name.starts_with('@') {
                continue;
            }
            let Some(super::Summary::Named(raw)) = &field.ty else {
                continue;
            };
            if (self.cancelled)() {
                return None;
            }
            // Even a bare alias can expand to a specialization or union.
            // A union inside a type argument belongs to that specialization.
            let resolved = self.resolve_in(field.owner(), raw);
            for arm in unions::members(&resolved) {
                if !arm.ends_with(')') || base(arm) != owner {
                    continue;
                }
                if found.as_deref().is_some_and(|prior| prior != arm)
                    || self.type_parameters(field.owner()).is_some()
                    || self.leaks_parameters(arm)
                {
                    return None;
                }
                found = Some(arm.to_owned());
            }
        }
        let concrete = found?;
        let result = self.specialize(&self.paths.instance(&concrete), &owner, ty)?;
        (result != ty).then_some((concrete, result))
    }

    pub(super) fn type_parameters(&self, owner: &str) -> Option<Vec<&'a str>> {
        self.type_declarations(owner)
            .find_map(|d| d.type_parameters())
    }

    // Whether a result still names a generic type's own parameter, as the T
    // in Array(T) from `Array.new(n) { ... }` evaluated without its block.
    pub(super) fn leaks_parameters(&self, ty: &str) -> bool {
        Syntax::parse(ty).is_some_and(|syntax| self.leaks_syntax(&syntax))
    }

    fn leaks_syntax(&self, syntax: &Syntax<'_>) -> bool {
        match &syntax.kind {
            Kind::Path {
                name,
                args: Some(args),
            } => {
                let params = self.type_parameters(name).unwrap_or_default();
                args.items.iter().any(|arg| {
                    matches!(arg.kind, Kind::Path { name: param, args: None }
                        if params.contains(&param) && self.constant_targets(param).is_empty())
                        || self.leaks_syntax(arg)
                })
            }
            Kind::Nilable(inner) | Kind::Group(inner) | Kind::Partial(inner) => {
                self.leaks_syntax(inner)
            }
            Kind::Union(arms) => arms.iter().any(|arm| self.leaks_syntax(arm)),
            Kind::Tuple(list) => list.items.iter().any(|item| self.leaks_syntax(item)),
            _ => false,
        }
    }

    pub(super) fn type_parameter(&self, owner: &str, name: &str) -> Option<usize> {
        self.parameter_slot(owner, name).map(|(i, _)| i)
    }

    // In Box(H, *T), H occupies one slot and T names the tuple of all
    // remaining arguments. The tuple can be empty.
    fn parameter_slot(&self, owner: &str, name: &str) -> Option<(usize, bool)> {
        self.type_parameters(owner)?
            .into_iter()
            .enumerate()
            .find_map(|(i, p)| {
                (p == name || p.strip_prefix('*') == Some(name)).then(|| (i, p.starts_with('*')))
            })
    }

    pub(crate) fn argument_type(&self, node: Node<'a>, depth: u8) -> Option<TypeRef> {
        let ty = self.receiver(node, depth)?;
        if ty.class || ty.name == UNKNOWN {
            return None;
        }
        if ty.name.starts_with('{') {
            return Some(self.paths.typed(&applied_name(ty.name.to_string())));
        }
        Some(ty.name)
    }

    // Follow simple aliases for value conversions only. A lib 'type' remains opaque.
    pub(super) fn unalias(&self, ty: &str) -> Option<String> {
        let mut ty = ty.to_owned();
        let mut remaining = Limits::ALIASES;
        while let Some((scope, target)) = self.alias_target(&ty) {
            if remaining == 0 {
                Limits::hit("ALIASES");
                return None;
            }
            remaining -= 1;
            ty = self.resolve_in(scope, target);
        }
        Some(ty)
    }

    // Cast only to a unique matching arm. In particular, a symbol
    // variable doesn't carry the name of an enum member.
    pub(crate) fn implicit_cast(
        &self,
        arg: Node<'a>,
        actual: &str,
        restriction: &str,
    ) -> Option<TypeRef> {
        let symbol = if actual == "Symbol" {
            if arg.kind() != "symbol" || arg.named_child_count() != 1 || arg.has_error() {
                return None;
            }
            Some(self.doc.source(arg.named_child(0)?))
        } else if matches!(numbers::parent(actual), Some("Int" | "Float")) {
            None
        } else {
            return None;
        };
        let literal = matches!(arg.kind(), "integer" | "float").then(|| self.doc.source(arg));
        if symbol.is_none()
            && literal.is_none()
            && self
                .program
                .target
                .flags
                .iter()
                .any(|f| f == "no_number_autocast")
        {
            return None;
        }
        let mut result = None;
        for arm in unions::members(restriction) {
            let ty = self.unalias(arm)?;
            let accepts = match symbol {
                Some(word) => self
                    .contributing(&ty)
                    .any(|(_, idx)| idx.accepts_symbol(&ty, word)),
                None => numbers::autocast(actual, &ty, literal),
            };
            if accepts {
                if result.as_deref().is_some_and(|prev| prev != ty) {
                    return None;
                }
                result = Some(self.paths.typed(&ty));
            }
        }
        result
    }

    pub(crate) fn restriction_type(&self, method: Node<'a>, owner: &str, wanted: &str) -> String {
        // Use the cached receiver only when a restriction needs substitution.
        if !owner.is_empty()
            && Limits::fits_type(wanted)
            && let Some(syntax) = Syntax::parse(wanted)
            && self.needs_receiver(owner, &syntax)
            && let Some(node) = method
                .parent()
                .and_then(|call| call.child_by_field_name("receiver"))
            && let Some(recv) = self.hint_type(node)
        {
            // The unknown arm carries no generic bindings. Project the
            // known receiver in a partial type such as Bag(Int32) | _.
            let concrete = match unions::members(&recv.name).as_slice() {
                [ty, UNKNOWN] => self.paths.member(ty),
                _ => recv,
            };
            if let Some(ty) = self.specialize_syntax(&concrete, owner, &syntax) {
                return ty;
            }
        }
        self.resolve_in(owner, wanted)
    }

    pub(super) fn is_abstract_type(&self, ty: &str) -> bool {
        self.dynamic_type(ty, false)
    }

    fn dynamic_type(&self, ty: &str, include_modules: bool) -> bool {
        self.type_declarations(base(ty)).any(|d| {
            matches!(d.kind, DeclarationKind::Class | DeclarationKind::Struct) && d.is_abstract()
                || include_modules && d.kind == DeclarationKind::Module && !d.is_lib()
        })
    }

    // An abstract or module argument can select a narrower overload at runtime.
    // Only consider subtypes named by the candidates, and retain the base
    // arm for all other implementations. No project-wide subclass search.
    pub(crate) fn dispatch_types<'d>(
        &self,
        actual: &str,
        restrictions: impl Iterator<Item = (&'d super::Declaration, usize, &'d str)>,
        resolve: impl Fn(&'d super::Declaration, &str) -> Option<String>,
        accepts: impl Fn(&'d super::Declaration, usize, &str) -> bool,
    ) -> Option<TypeRef> {
        let mut restrictions = restrictions.peekable();
        restrictions.peek()?;
        let abstract_types: Vec<_> = unions::members(actual)
            .into_iter()
            .filter(|ty| self.dynamic_type(ty, true))
            .collect();
        if abstract_types.is_empty() {
            return None;
        }
        let mut types = unions::Results::new(&self.paths);
        types.add(actual, false)?;
        for (d, slot, wanted) in restrictions {
            let Some(restriction) = resolve(d, wanted) else {
                continue;
            };
            for child in unions::members(&restriction) {
                for parent in &abstract_types {
                    if base(child) == base(parent) {
                        continue;
                    }
                    if self
                        .as_ancestor(child, base(parent))
                        .is_some_and(|t| rank(&t, parent, 0) > 0)
                    {
                        types.add(child, false)?;
                    } else if applied(parent).is_some()
                        && let Some(bound) = self.implementing_type(base(child), parent)
                        && accepts(d, slot, &bound)
                    {
                        // For a free restriction Ordered(T) that includes
                        // Source(T), Source(String) can select Ordered(String).
                        // A fixed slot still has to match before adding the arm.
                        types.add(&bound, false)?;
                    }
                }
            }
        }
        types.finish().map(|ty| ty.name)
    }

    pub(crate) fn restriction_rank(
        &self,
        method: Node<'a>,
        owner: &str,
        actual: &str,
        wanted: &str,
    ) -> u8 {
        let restriction = self.restriction_type(method, owner, wanted);
        // Substitution on an open receiver can turn T into _. It can
        // accept a value but must lose to a concrete restriction.
        if restriction == UNKNOWN {
            return 1;
        }
        self.resolved_rank(actual, &restriction)
    }

    pub(crate) fn resolved_rank(&self, actual: &str, restriction: &str) -> u8 {
        self.argument_type_rank(actual, restriction, false)
    }

    pub(crate) fn argument_type_rank(&self, actual: &str, restriction: &str, open: bool) -> u8 {
        let score = rank_type(actual, restriction, 0, open);
        if score != 0 {
            return score;
        }
        let parents = self.lineage(&self.paths.member(actual));
        let wanted = unions::members(restriction);
        for &part in &wanted {
            let parent = base(part);
            if !parents.iter().any(|p| p == parent) {
                continue;
            }
            // Sharing a generic owner is insufficient. Compare the argument
            // as that ancestor, ranking it below a direct exact match.
            let score = if part == parent {
                // A bare ancestor cannot outrank the bare constructor of
                // the argument itself. Compare tied restrictions in select.
                1
            } else if let Some(binding) = self.as_ancestor(actual, parent) {
                rank_type(&binding, part, 0, open).min(3)
            } else {
                0
            };
            if score > 0 {
                return if wanted.len() > 1 { 1 } else { score };
            }
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, index::Index, target::DEFAULT_TARGET};

    #[test]
    fn rank_keeps_unions_and_wildcards_in_their_own_slots() {
        let actual = "Pair(Array(Int32), String)";
        for (wanted, score) in [
            (actual, 4),
            ("Pair", 1),
            ("::Pair(::Array(Int | Float), _)", 2),
            ("Pair(Array(Float), _)", 0),
            ("Pair(Array(Int32), String) | Nil", 3),
            ("Array(Int32) | String", 0),
            ("Pair(Array(Int32), String", 0),
        ] {
            assert_eq!(rank(actual, wanted, 0), score, "{wanted}");
        }
        assert_eq!(rank("String", "Int32 -> Bool | String", 0), 0);
        assert_eq!(rank("String", "(Int32 -> Bool) | String", 0), 3);
    }

    #[test]
    fn tuple_restrictions_use_labels_and_preserve_specificity_across_spellings() {
        assert_eq!(rank("Tuple(Int32, String)", "{Int32, String}", 0), 4);
        assert_eq!(rank("{Int32, String}", "Tuple(_, String)", 0), 2);
        let row = "NamedTuple(age: Int32, name: String)";
        assert_eq!(rank(row, "{name: String, age: Int32}", 0), 4);
        assert_eq!(rank(row, "{name: String, age: _}", 0), 2);
        assert_eq!(rank(row, "{name: String, name: String}", 0), 0);
        assert_eq!(rank(row, "{name: String}", 0), 0);
    }

    #[test]
    fn substitutions_follow_type_nodes_and_respect_declaration_scope() {
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, "class Box(T); end".into(), 0);
        let index = Index::collect(&doc);
        let analysis = Ctx::new("main", &doc, vec![("main", &index)], &DEFAULT_TARGET);
        let substitute = |ty| analysis.substitute(Some("Box(Int32)"), "Box", ty, 0);
        assert_eq!(
            substitute("{item: Hash(String, T?), other: {T*[4], T[4]*}}").as_deref(),
            Some(
                "{item: Hash(String, Int32?), other: {StaticArray(Pointer(Int32), 4), Pointer(StaticArray(Int32, 4))}}"
            )
        );
        assert_eq!(
            analysis
                .substitute_in(
                    Some("Box(Int32)"),
                    "Box",
                    "{value: T.class, other: X::T}",
                    0,
                    &|name| (name == "T").then(|| "String".into())
                )
                .as_deref(),
            Some("{value: String.class, other: X::T}")
        );
        assert_eq!(
            analysis
                .substitute(
                    Some("Tuple(Int32, String, String)"),
                    "Tuple",
                    "Union(*T)",
                    0
                )
                .as_deref(),
            Some("Int32 | String")
        );
        assert_eq!(substitute("Box(T[)"), None);
    }
}
