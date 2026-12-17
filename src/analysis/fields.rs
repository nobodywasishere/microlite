//! Resolve instance storage once for variable reads, getters and return paths.
//! A field restriction constrains every constructor. Without one, compatible
//! constructor paths contribute their evidence independently.
use super::{Analysis, Declaration, Receiver, Summary, unions::Results};
use crate::analysis::unions::UNKNOWN;

impl Analysis<'_> {
    fn field_sources(&self, target: &Receiver, name: &str) -> Vec<(&str, &Declaration)> {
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

    pub(super) fn field_targets(&self, target: &Receiver, name: &str) -> Vec<(&str, &Declaration)> {
        let mut fields = self.field_sources(target, name);
        if fields.iter().any(|(_, d)| !d.lazy_field) {
            fields.retain(|(_, d)| !d.lazy_field);
        }
        fields
    }

    pub(super) fn field_type(&self, target: &Receiver, name: &str) -> Option<Receiver> {
        let fields = self.field_sources(target, name);
        let resolve = |field: &Declaration| {
            match &field.ty {
                // Inside the generic class itself, T is still a type name.
                // Do not discard the enclosing Pointer(T) or Array(T).
                Some(Summary::Named(ty)) if field.owner == target.name => {
                    Some(self.resolve_in(&field.owner, ty))
                }
                Some(Summary::Named(ty)) => self.specialize(target, &field.owner, ty),
                _ => None,
            }
        };
        let mut result = Results::default();
        let has_lazy = fields.iter().any(|(_, d)| d.lazy_field);
        let mut can_initialize = false;
        for (_, field) in fields.iter().filter(|(_, d)| !d.lazy_field) {
            let ty = resolve(field);
            let ty = ty.as_deref().unwrap_or(UNKNOWN);
            result.add(ty, false)?;
            if has_lazy && !can_initialize {
                can_initialize = super::unions::members(ty)
                    .iter()
                    .any(|arm| matches!(*arm, "Nil" | "Bool" | UNKNOWN));
            }
        }
        // A lazy default may not have run yet. A guaranteed truthy
        // constructor value, on the other hand, bypasses ||= entirely.
        if has_lazy && fields.iter().all(|(_, d)| d.lazy_field) {
            result.add("Nil", false)?;
            can_initialize = true;
        }
        if can_initialize {
            for (_, field) in fields.iter().filter(|(_, d)| d.lazy_field) {
                result.add(resolve(field).as_deref().unwrap_or(UNKNOWN), false)?;
            }
        }
        result.finish()
    }
}
