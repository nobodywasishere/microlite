//! A restriction retains its source spelling for signatures and reflection.
//! Semantic identity is scoped to the originating table.
use super::{
    Interner, PathId,
    arena::{Ty, TyId},
};
use std::{
    fmt,
    hash::{Hash, Hasher},
    ops::Deref,
};

#[derive(Clone)]
pub struct TypeRef {
    paths: Interner,
    spelling: PathId,
    id: Option<TyId>,
}

impl Interner {
    // A lookup can resolve a declaration to its existing spelling. Reuse
    // its handle, and keep only changed spellings in the query's arena.
    pub fn resolved(&self, original: &TypeRef, spelling: &str) -> TypeRef {
        if original.as_str() == spelling {
            original.clone()
        } else {
            self.typed(spelling)
        }
    }

    pub fn typed(&self, spelling: &str) -> TypeRef {
        let spelling = self.intern(spelling);
        TypeRef {
            paths: self.clone(),
            spelling,
            id: self.parsed(spelling),
        }
    }
}

impl TypeRef {
    pub fn as_str(&self) -> &str {
        self.paths.resolve(self.spelling)
    }

    /// Malformed annotations remain available for navigation without
    /// acquiring a semantic identity.
    pub fn canonical(&self, compact: bool) -> Option<String> {
        self.paths.display(self.id?, compact)
    }

    // Both Proc(A, R) and A -> R lower to the same callable type.
    pub(crate) fn proc_result(&self) -> Option<(usize, String)> {
        let Ty::Proc {
            params,
            result: Some(id),
        } = self.paths.get(self.id?)?
        else {
            return None;
        };
        Some((params.len(), self.paths.display(*id, false)?))
    }

    /// A constant index selects one slot before ordinary method overloads.
    pub fn tuple_element(&self, key: &str, optional: bool) -> Option<String> {
        let slot = match self.paths.get(self.id?)? {
            Ty::Tuple(fields) => {
                let index = key.parse::<isize>().ok()?;
                let index = if index < 0 {
                    fields.len().checked_add_signed(index)
                } else {
                    Some(index as usize)
                };
                index.and_then(|i| fields.get(i)).copied()
            }
            Ty::NamedTuple(fields) => {
                fn unquote(s: &str) -> Option<&str> {
                    s.strip_prefix('"')?.strip_suffix('"')
                }
                let key = match key.strip_prefix(':') {
                    Some(symbol) => unquote(symbol).unwrap_or(symbol),
                    None => unquote(key)?,
                };
                if key.contains(['\\', '#']) {
                    return None;
                }
                fields.iter().find_map(|id| match self.paths.get(*id)? {
                    Ty::Field { name, ty } => {
                        let label = self.paths.resolve(*name);
                        (unquote(label).unwrap_or(label) == key).then_some(*ty)
                    }
                    _ => None,
                })
            }
            _ => return None,
        };
        match slot {
            Some(ty) => self.paths.display(ty, false),
            None if optional => Some("Nil".to_owned()),
            None => None,
        }
    }

    pub fn bind(&mut self, scope: u32, vars: &[&str]) {
        if let Some(syntax) = super::parse::Syntax::parse(self.as_str()) {
            self.id = self
                .paths
                .lower(&syntax, &|name| vars.contains(&name).then_some(scope));
        }
    }

    /// Only a bare self can reuse the receiver verbatim. A normalized
    /// union or group still needs source-aware substitution.
    pub fn is_bare_self(&self) -> bool {
        self.as_str() == "self"
            && matches!(
                self.id.and_then(|id| self.paths.get(id)),
                Some(Ty::SelfType)
            )
    }

    pub fn is_parameter(&self) -> bool {
        // A bare variable binds the entire argument. A compound restriction
        // can normalize to a single node but still needs ordinary matching.
        matches!(self.id.and_then(|id| self.paths.get(id)), Some(Ty::Param { name, .. }) if *name == self.spelling)
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self.id.and_then(|id| self.paths.get(id)), Some(Ty::Unknown))
    }

    // Unknown elements inside a collection or proc do not make the outer
    // receiver partial. The arena has already flattened top-level unions.
    pub fn has_unknown_arm(&self) -> bool {
        match self.id.and_then(|id| self.paths.get(id)) {
            Some(Ty::Unknown) => true,
            Some(Ty::Union(arms)) => arms
                .iter()
                .any(|&id| matches!(self.paths.get(id), Some(Ty::Unknown))),
            Some(_) => false,
            None => super::unions::members(self).contains(&super::unions::UNKNOWN),
        }
    }

    /// Compare repeated generic bindings after removing top-level unknown
    /// arms. Nested unknowns still participate in the type's identity.
    /// Never compare raw IDs across tables or guess for malformed inputs.
    pub fn same_known_arms(&self, other: &Self) -> Option<bool> {
        if !self.paths.shared_with(&other.paths) {
            return None;
        }
        let known = |id| {
            let (single, arms) = match self.paths.get(id)? {
                Ty::Union(arms) => (None, arms.as_ref()),
                Ty::Unknown => (None, &[][..]),
                _ => (Some(id), &[][..]),
            };
            Some(
                single.into_iter().chain(
                    arms.iter()
                        .copied()
                        .filter(|&i| !matches!(self.paths.get(i), Some(Ty::Unknown))),
                ),
            )
        };
        Some(known(self.id?)?.eq(known(other.id?)?))
    }

    pub fn has_typeof_argument(&self) -> bool {
        matches!(self.id.and_then(|id| self.paths.get(id)), Some(Ty::Path(_, args))
            if args.iter().any(|&id| matches!(self.paths.get(id), Some(Ty::TypeOf(_)))))
    }

    pub fn rebind(&mut self, paths: &Interner) {
        if !self.paths.shared_with(paths) {
            *self = paths.typed(self.as_str());
        }
    }
}

// Declaration and overload equality compares written restrictions. An alias,
// a type parameter and a constant can have the same spelling at this stage.
impl PartialEq for TypeRef {
    fn eq(&self, other: &Self) -> bool {
        if self.paths.shared_with(&other.paths) {
            self.spelling == other.spelling
        } else {
            self.as_str() == other.as_str()
        }
    }
}

impl Eq for TypeRef {}

impl PartialEq<str> for TypeRef {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for TypeRef {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl Hash for TypeRef {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl fmt::Debug for TypeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for TypeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for TypeRef {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Deref for TypeRef {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_bindings_compare_structural_arms_within_one_arena() {
        let types = Interner::default();
        let left = types.typed("{String, Int32} | Nil | _");
        assert_eq!(
            left.same_known_arms(&types.typed("Tuple(String, Int32)?")),
            Some(true)
        );
        assert_eq!(
            left.same_known_arms(&types.typed("{String, _}?")),
            Some(false)
        );
        assert_eq!(
            left.same_known_arms(&Interner::default().typed("String")),
            None
        );
    }

    #[test]
    fn partiality_only_includes_unknowns_at_the_dispatch_level() {
        let types = Interner::default();
        for name in [
            "_",
            "?",
            "A | _",
            "~(A | B)",
            "Union(A, Union(B, _))",
            "NoReturn | _",
        ] {
            assert!(types.typed(name).has_unknown_arm(), "{name}");
        }
        for name in ["A?", "Array(_)", "{key: _}", "(A -> _)?", "A | Box(B | _)"] {
            assert!(!types.typed(name).has_unknown_arm(), "{name}");
        }
    }

    #[test]
    fn binding_one_declaration_never_binds_a_different_use_of_the_same_spelling() {
        let paths = Interner::default();
        let mut t = paths.typed("T");
        let mut independent = t.clone();
        let mut container = paths.typed("Array(T)");
        let mut qualified = paths.typed("Scope::T");
        let scope = paths.next_scope().unwrap();
        for ty in [&mut t, &mut container, &mut qualified] {
            ty.bind(scope, &["T"]);
        }
        independent.bind(paths.next_scope().unwrap(), &["T"]);
        assert!(t.is_parameter() && independent.is_parameter());
        assert_ne!(t.id, independent.id);
        assert!(!paths.typed("T").is_parameter());
        assert!(!qualified.is_parameter());
        assert!(!container.is_parameter());
        let Some(Ty::Path(_, args)) = paths.get(container.id.unwrap()) else {
            panic!()
        };
        assert_eq!(args.first().copied(), t.id);
    }

    #[test]
    fn reusing_an_unbound_type_does_not_override_a_lexical_parameter() {
        let paths = Interner::default();
        let unbound = paths.typed("T");
        let syntax = crate::parse::Syntax::parse("T").unwrap();
        let bound = paths
            .lower(&syntax, &|name| (name == "T").then_some(1))
            .unwrap();
        assert_ne!(unbound.id, Some(bound));
        assert_eq!(paths.typed("T").id, unbound.id);
    }

    #[test]
    fn source_spelling_survives_semantic_normalization_and_cross_server_import() {
        let a = Interner::default();
        let b = Interner::default();
        let mut original = a.typed("Array(Union(B, A, _))");
        let equivalent = a.typed("Array(~(A | B))");
        assert_eq!(original.id.unwrap(), equivalent.id.unwrap());
        assert_ne!(original, equivalent);
        assert_eq!(original.canonical(true).as_deref(), Some("Array(~(A | B))"));
        let unrelated = b.typed("Other");
        assert_ne!(unrelated, original);
        original.rebind(&b);
        assert_eq!(original.as_str(), "Array(Union(B, A, _))");
        assert_eq!(original.id, b.typed(equivalent.as_str()).id);
        let incomplete = b.typed("Array(");
        assert_eq!(incomplete.as_str(), "Array(");
        assert_eq!(incomplete.canonical(false), None);
    }
}
