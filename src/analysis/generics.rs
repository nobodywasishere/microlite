//! Instantiate restrictions in the namespace that declared them. A derived
//! class can bind its parent's parameters even if it has no parameters itself.
use super::{Analysis, Receiver, blocks::types, numbers, unions};
use crate::analysis::unions::UNKNOWN;
use tree_sitter::Node;

pub(super) fn named_field(slot: &str) -> Option<(&str, &str)> {
    let (label, value) = slot.split_once(": ")?;
    label
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then_some((label, value))
}

// Crystal displays tuples with braces but resolves their methods through
// Tuple or NamedTuple, including when each union member has a different shape.
pub(super) fn base(name: &str) -> &str {
    if let Some(body) = name.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        if named_field(body.trim()).is_some() {
            "NamedTuple"
        } else {
            "Tuple"
        }
    } else {
        name.split('(').next().unwrap()
    }
}

impl Receiver {
    // The local body can fill missing fields while the application keeps
    // its own concrete argument types.
    pub(super) fn fill_tuple(&self, local: &Self) -> Option<Self> {
        fn fields(s: &str) -> Option<Vec<&str>> {
            types(s.strip_prefix('{')?.strip_suffix('}')?)
        }
        let mut result = fields(&self.name)?;
        let inferred = fields(&local.name)?;
        if result.len() != inferred.len() || !result.contains(&UNKNOWN) {
            return None;
        }
        for (slot, value) in result.iter_mut().zip(inferred) {
            if *slot == UNKNOWN {
                *slot = value;
            }
        }
        let name = traced_type!(format!("{{{}}}", result.join(", ")));
        (name.len() <= 4096).then_some(Self { name, class: false })
    }

    pub(super) fn refines(&self, other: &Self) -> bool {
        let known = unions::members(&other.name);
        known.contains(&UNKNOWN)
            || unions::members(&self.name)
                .into_iter()
                .all(|ty| known.contains(&ty) || known.contains(&base(ty)))
    }
}

// Literal tuples and Tuple(...) share the same generic declaration.
pub(super) fn applied_name(name: String) -> String {
    if let Some(parts) = name.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
        && unions::members(&name).len() == 1
    {
        return traced_type!(format!("{}({parts})", base(&name)));
    }
    name
}

pub(super) fn applied(name: &str) -> Option<(&str, Vec<&str>)> {
    let (base, params) = name.split_once('(')?;
    Some((base, types(params.strip_suffix(')')?)?))
}

impl Analysis<'_> {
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
        if depth >= 8 || ty.len() > 4096 {
            return None;
        }
        let ty = ty.trim();
        if let Some((label, value)) = named_field(ty) {
            let value = self.substitute_in(concrete, scope, value, depth + 1, variable)?;
            return Some(format!("{label}: {value}"));
        }
        // Resolve method variables before same-named class parameters and
        // constants. Their values already belong to the calling namespace.
        if let Some(value) = variable(ty) {
            return Some(value);
        }
        if let Some(base) = ty.strip_suffix(".class")
            && let Some(value) = variable(base)
        {
            return Some(traced_type!(format!("{value}.class")));
        }
        if ty.contains('|') || ty.ends_with('?') || ty.starts_with('(') || ty.starts_with("Union(")
        {
            let arms = unions::members(ty);
            if arms.as_slice() != [ty] {
                let mut result = unions::Results::default();
                for arm in arms {
                    let name = self.substitute_in(concrete, scope, arm, depth + 1, variable);
                    result.add(name.as_deref().unwrap_or(UNKNOWN), false)?;
                }
                return result.name();
            }
        }
        // Postfix types bind tighter than a union. Peel one suffix at a
        // time so T*[N] and T[N]* retain their distinct element types.
        if let Some(inner) = ty.strip_suffix('*') {
            let inner = self.substitute_in(concrete, scope, inner, depth + 1, variable)?;
            return Some(traced_type!(format!("Pointer({inner})")));
        }
        if let Some((inner, size)) = ty.strip_suffix(']').and_then(|s| s.rsplit_once('[')) {
            let inner = self.substitute_in(concrete, scope, inner, depth + 1, variable)?;
            let size = self.substitute_in(concrete, scope, size, depth + 1, variable)?;
            return Some(traced_type!(format!("StaticArray({inner}, {size})")));
        }
        if let Some(members) = ty.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let parts = types(members)?
                .into_iter()
                .map(|arg| self.substitute_in(concrete, scope, arg, depth + 1, variable))
                .collect::<Option<Vec<_>>>()?;
            return Some(traced_type!(format!("{{{}}}", parts.join(", "))));
        }
        if let Some((base, args)) = applied(ty) {
            // Union(*Types) folds only the variadic part of an instantiation.
            // Crystal predeclares Tuple(*T) before loading the SDK source.
            if base == "Union"
                && let [pack] = args.as_slice()
                && pack.starts_with('*')
            {
                let (owner, values) = applied(concrete?)?;
                let start = match (owner, *pack) {
                    ("Tuple", "*T") => 0,
                    _ => self.type_parameter(owner, pack)?,
                };
                let arms = values.get(start..)?;
                if arms.is_empty() {
                    return None;
                }
                return Some(unions::join(arms).unwrap_or_else(|| UNKNOWN.into()));
            }
            let args = args
                .into_iter()
                .map(|arg| self.substitute_in(concrete, scope, arg, depth + 1, variable))
                .collect::<Option<Vec<_>>>()?;
            return Some(traced_type!(format!(
                "{}({})",
                self.resolve_leaf(scope, base),
                args.join(", ")
            )));
        }
        if let Some(concrete) = concrete {
            if ty == "self" {
                return Some(concrete.to_owned());
            }
            if let Some(i) = self.type_parameter(concrete.split('(').next()?, ty) {
                // A bare generic supplies no evidence for its parameters.
                let (_, args) = applied(concrete)?;
                return Some(args.get(i)?.to_string());
            }
        }
        let path = self.resolve_leaf(scope, ty);
        if let Some(cached) = self.aliases.borrow().get(&path) {
            return Some(cached.clone().unwrap_or(path));
        }
        // Leave a recursive reference spelled as the alias. Only type
        // inference expands unions and instantiated types. Navigation still targets the alias.
        self.aliases.borrow_mut().insert(path.clone(), None);
        if let Some((owner, target)) = self.alias_target(&path)
            && let Some(expanded) = self.substitute(None, owner, target, depth + 1)
            && (expanded.contains(['|', '?'])
                || applied(&expanded).is_some()
                || target.contains(['*', '[']))
        {
            self.aliases
                .borrow_mut()
                .insert(path, Some(expanded.clone()));
            return Some(expanded);
        }
        Some(path)
    }

    pub(crate) fn specialize(&self, recv: &Receiver, owner: &str, ty: &str) -> Option<String> {
        if owner.is_empty()
            || (!ty.contains(['(', '{', '|', '*', '['])
                && !ty.starts_with("self")
                && self
                    .type_parameter(owner, ty.trim_end_matches('?'))
                    .is_none())
        {
            return Some(self.resolve_in(owner, ty));
        }
        if matches!(ty, "self" | "self?") {
            return if ty == "self?" {
                unions::optional(&recv.name)
            } else {
                Some(recv.name.clone())
            };
        }
        let concrete = self.ancestor(&recv.name, recv.class, owner)?;
        self.substitute(Some(&concrete), owner, ty, 0)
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
            let base = concrete.split('(').next()?;
            if base == owner {
                return Some(concrete);
            }
            if seen.len() >= 24 || seen.iter().any(|(s, c)| s == base && *c == class) {
                continue;
            }
            seen.push((base.to_string(), class));
            for (_, index) in self.contributing(base) {
                let Some(ids) = index.constants.get(base) else {
                    continue;
                };
                for &i in ids {
                    let d = &index.declarations[i];
                    if let Some(parent) = &d.superclass {
                        pending.push((
                            self.substitute(Some(&concrete), &d.owner, parent, 0)?,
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

// A restriction can be less specific than the argument, e.g. Array(Array)
// for Array(Array(Int32)). A conflicting type argument is never a match.
pub(super) fn rank(actual: &str, wanted: &str, depth: u8) -> u8 {
    let wanted = wanted.trim_start_matches("::");
    if actual == wanted {
        return 4;
    }
    if depth >= 8 {
        return 0;
    }
    let alternatives = unions::members(wanted);
    if alternatives.len() > 1 {
        // A direct arm beats a superclass restriction, but not a
        // dedicated overload for this one type.
        if alternatives.contains(&actual) {
            return 3;
        }
        return u8::from(
            alternatives
                .into_iter()
                .any(|part| rank(actual, part, depth + 1) > 0),
        );
    }
    if let Some((base, args)) = applied(actual) {
        if wanted == base {
            return 1;
        }
        if let Some((other, params)) = applied(wanted)
            && base == other
            && args.len() == params.len()
            && args
                .iter()
                .zip(params)
                .all(|(arg, param)| param == "_" || rank(arg, param, depth + 1) > 0)
        {
            return 2;
        }
    }
    let parent = numbers::parent(actual);
    if parent == Some(wanted) {
        return 3;
    }
    u8::from(parent.and_then(numbers::parent) == Some(wanted)) * 2
}

impl<'a> Analysis<'a> {
    pub(super) fn type_parameters(&self, owner: &str) -> Option<&'a str> {
        self.contributing(owner).find_map(|(_, index)| {
            index.constants.get(owner)?.iter().find_map(|id| {
                let decl = &index.declarations[*id];
                let (_, tail) = decl.signature.split_once(&decl.name)?;
                let (params, _) = tail.strip_prefix('(')?.split_once(')')?;
                Some(params)
            })
        })
    }

    pub(super) fn type_parameter(&self, owner: &str, name: &str) -> Option<usize> {
        self.type_parameters(owner)?
            .split(',')
            .position(|p| p.trim() == name)
    }

    pub(crate) fn argument_type(&self, node: Node<'a>, depth: u8) -> Option<String> {
        let ty = self.receiver(node, depth)?;
        if ty.class || ty.name == UNKNOWN {
            return None;
        }
        Some(applied_name(ty.name))
    }

    pub(crate) fn enum_cast(&self, mut arg: Node<'a>, owner: &str, wanted: &str) -> bool {
        if arg.kind() == "named_expr" {
            let Some(value) = arg.named_child(1) else {
                return false;
            };
            arg = value;
        }
        if arg.kind() != "symbol" || arg.named_child_count() != 1 || arg.has_error() {
            return false;
        }
        let word = self.doc.source(arg.named_child(0).unwrap());
        unions::members(&self.resolve_in(owner, wanted))
            .into_iter()
            .any(|ty| {
                self.contributing(ty)
                    .any(|(_, idx)| idx.accepts_symbol(ty, word))
            })
    }

    // A lib function accepts C conversions that don't participate in
    // normal method dispatch. Preserve exact matches ahead of conversions.
    pub(crate) fn lib_conversion(
        &self,
        method: &super::Declaration,
        mut arg: Node<'a>,
        actual: &str,
        wanted: &str,
    ) -> bool {
        if method.kind != 12
            || !method.class_method
            || method.signature.split_whitespace().next() != Some("fun")
        {
            return false;
        }
        if arg.kind() == "named_expr" {
            let Some(value) = arg.named_child(1) else {
                return false;
            };
            arg = value;
        }
        let original = self.resolve_in(&method.owner, wanted);
        let mut expected = original.clone();
        // Simple aliases retain their names for hover. A C parameter
        // still has the conversion rules of its underlying ABI type.
        for _ in 0..8 {
            let Some((scope, target)) = self.alias_target(&expected) else {
                break;
            };
            expected = self.resolve_in(scope, target);
        }
        if actual == expected {
            return true;
        }
        if actual == "Nil" {
            return base(&expected) == "Pointer" || super::blocks::signature(&expected).is_some();
        }
        if expected == "Pointer(Void)" {
            return base(actual) == "Pointer";
        }
        if !matches!(arg.kind(), "integer" | "float") {
            return false;
        }
        // Platform guards can hide the storage type of a declared alias.
        // A missing word size should not erase the declared function result.
        matches!(numbers::parent(&expected), Some("Int" | "Float"))
            || (expected != original
                && expected
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, ':' | '_'))
                && crate::macros::builtin(&expected).is_none()
                && !self
                    .contributing(&expected)
                    .any(|(_, file)| file.constants.contains_key(&expected)))
    }

    fn restriction_type(&self, method: Node<'a>, owner: &str, wanted: &str) -> String {
        // Use the cached receiver only when a restriction needs substitution.
        if !owner.is_empty()
            && (wanted.contains(['(', '|', '?', '*', '['])
                || wanted == "self"
                || self.type_parameter(owner, wanted).is_some())
            && let Some(node) = method
                .parent()
                .and_then(|call| call.child_by_field_name("receiver"))
            && let Some(recv) = self.hint_type(node)
        {
            // The unknown arm carries no generic bindings. Project the
            // known receiver in a partial type such as Bag(Int32) | _.
            let concrete = match unions::members(&recv.name).as_slice() {
                [ty, UNKNOWN] => Receiver::from_member(ty),
                _ => recv,
            };
            if let Some(ty) = self.specialize(&concrete, owner, wanted) {
                return ty;
            }
        }
        self.resolve_in(owner, wanted)
    }

    pub(super) fn is_abstract_type(&self, ty: &str) -> bool {
        let name = base(ty);
        self.contributing(name).any(|(_, index)| {
            let Some(ids) = index.constants.get(name) else {
                return false;
            };
            ids.iter().any(|&id| {
                let d = &index.declarations[id];
                matches!(d.kind, 5 | 23) && d.is_abstract()
            })
        })
    }

    // An abstract argument can select a more specific overload at runtime.
    // Only consider subtypes named by the candidates, and retain the base
    // arm for all other implementations. No project-wide subclass search.
    pub(crate) fn dispatch_types<'d>(
        &self,
        method: Node<'a>,
        actual: &str,
        restrictions: impl Iterator<Item = (&'d str, &'d str)>,
    ) -> Option<String> {
        let mut restrictions = restrictions.peekable();
        restrictions.peek()?;
        let abstract_types: Vec<_> = unions::members(actual)
            .into_iter()
            .filter(|ty| self.is_abstract_type(ty))
            .collect();
        if abstract_types.is_empty() {
            return None;
        }
        let mut types = unions::Results::default();
        types.add(actual, false)?;
        for (owner, wanted) in restrictions {
            let restriction = self.restriction_type(method, owner, wanted);
            for child in unions::members(&restriction) {
                if abstract_types.iter().any(|parent| {
                    base(child) != base(parent)
                        && self
                            .as_ancestor(child, base(parent))
                            .is_some_and(|ty| rank(&ty, parent, 0) > 0)
                }) {
                    types.add(child, false)?;
                }
            }
        }
        types.name()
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
        let score = rank(actual, restriction, 0);
        if score != 0 {
            return score;
        }
        let parents = self.lineage(&Receiver::from_member(actual));
        let wanted = unions::members(restriction);
        for &part in &wanted {
            let parent = base(part);
            if !parents.iter().any(|p| p == parent) {
                continue;
            }
            // Sharing a generic owner is insufficient. Compare the argument
            // as that ancestor, ranking it below a direct exact match.
            let score = if part == parent {
                2
            } else if let Some(binding) = self.as_ancestor(actual, parent) {
                rank(&binding, part, 0).min(3)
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
