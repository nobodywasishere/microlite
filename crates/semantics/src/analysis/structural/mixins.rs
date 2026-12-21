//! A class can satisfy a contract entirely through its parent and mixins,
//! without declaring any of the methods itself.
use super::{BTreeSet, Ctx};
use microlite_index::DeclarationKind;
use microlite_types::Limits;

impl Ctx<'_> {
    pub(in crate::analysis) fn add_mixin_candidates(
        &self,
        candidates: &mut BTreeSet<String>,
    ) -> Option<()> {
        // A class can only inherit a single parent. A new combination of
        // operations from separate owners must therefore add a module.
        let mut pending = Vec::new();
        for name in candidates.iter() {
            if self.contributing(name).any(|(_, file)| {
                file.constants.get(name).is_some_and(|ids| {
                    ids.iter().any(|&id| {
                        let d = &file.declarations[id];
                        d.kind == DeclarationKind::Module && !d.is_lib()
                    })
                })
            }) {
                pending.push(name.clone());
            }
        }
        // Include paths may be relative. Treat the final component as a
        // prefilter only. Normal lookup checks the fully resolved lineage.
        let mut seen = BTreeSet::new();
        let mut remaining = Limits::STRUCTURAL_VISITS;
        while let Some(name) = pending.pop() {
            let leaf = name.rsplit("::").next()?;
            if !seen.insert(leaf.to_owned()) {
                continue;
            }
            for (_, file) in &self.program.files {
                for decl in file.including(leaf) {
                    remaining = remaining.checked_sub(1).or_else(|| {
                        Limits::hit("STRUCTURAL_VISITS");
                        None
                    })?;
                    let owner = decl.qualified();
                    if candidates.insert(owner.clone()) && decl.kind == DeclarationKind::Module {
                        // A module can itself be included by other owners.
                        pending.push(owner);
                    }
                }
            }
        }
        Some(())
    }
}
