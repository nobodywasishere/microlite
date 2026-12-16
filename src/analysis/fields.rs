//! Resolve instance storage once for variable reads, getters and return paths.
//! A field restriction constrains every constructor. Without one, compatible
//! constructor paths contribute their evidence independently.
use super::{Analysis, Declaration, Receiver, Summary, unions::Results};
use crate::analysis::unions::UNKNOWN;

impl Analysis<'_> {
    pub(super) fn field_targets(&self, target: &Receiver, name: &str) -> Vec<(&str, &Declaration)> {
        let mut fields = vec![];
        for owner in self.lineage(target) {
            for (uri, index) in self.contributing(&owner) {
                if let Some(ids) = index.fields.get(&owner) {
                    for &id in ids {
                        let field = &index.declarations[id];
                        if field.name == name {
                            fields.push((*uri, field));
                        }
                    }
                }
            }
        }
        if fields.iter().any(|(_, d)| d.field_restriction) {
            fields.retain(|(_, d)| d.field_restriction);
        }
        fields
    }

    pub(super) fn field_type(&self, target: &Receiver, name: &str) -> Option<Receiver> {
        let mut result = Results::default();
        for (_, field) in self.field_targets(target, name) {
            let ty = match &field.ty {
                // Inside the generic class itself, T is still a type name.
                // Do not discard the enclosing Pointer(T) or Array(T).
                Some(Summary::Named(ty)) if field.owner == target.name => {
                    Some(self.resolve_in(&field.owner, ty))
                }
                Some(Summary::Named(ty)) => self.specialize(target, &field.owner, ty),
                _ => None,
            };
            result.add(ty.as_deref().unwrap_or(UNKNOWN), false)?;
        }
        result.finish()
    }
}
