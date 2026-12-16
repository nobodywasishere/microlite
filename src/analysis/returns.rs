use super::{Analysis, Declaration, Receiver, Summary};
use crate::index::returns::{Exit, Source};

// Merge reachable alternatives. A recursive call on the same receiver
// contributes no new type. At least one concrete return must anchor it.
#[derive(Default)]
pub(super) struct Results {
    concrete: Option<String>,
    nil: bool,
}

impl Results {
    pub(super) fn add(&mut self, ty: &str, discard_nil: bool) -> Option<()> {
        if !discard_nil && (ty == "Nil" || ty.ends_with('?')) {
            self.nil = true;
        }
        let name = ty.trim_end_matches('?');
        if name != "Nil" && name != "NoReturn" {
            if self.concrete.as_ref().is_some_and(|other| other != name) {
                return None;
            }
            self.concrete = Some(name.into());
        }
        Some(())
    }

    pub(super) fn finish(self) -> Option<Receiver> {
        let name = match (self.concrete, self.nil) {
            (Some(ty), false) => ty,
            (Some(ty), true) => format!("{ty}?"),
            (None, true) => "Nil".into(),
            (None, false) => return None,
        };
        Some(Receiver { name, class: false })
    }
}

impl Analysis<'_> {
    pub(super) fn field_type(&self, target: &Receiver, name: &str) -> Option<Receiver> {
        let owners = self.lineage(target);
        let fields: Vec<_> = self
            .declarations()
            .filter(|(_, d)| {
                d.kind == 8 && d.name == name && d.ty.is_some() && owners.contains(&d.owner)
            })
            .collect();
        let field = Self::unique_result(&fields)?;
        let Summary::Named(ty) = field.ty.as_ref()? else {
            return None;
        };
        Some(Receiver {
            name: self.specialize(target, &field.owner, ty)?,
            class: false,
        })
    }

    fn member_type(&self, target: &Receiver, name: &str, budget: &mut u8) -> Option<Receiver> {
        if name.starts_with('@') {
            return self.field_type(target, name);
        }
        let mut matches = self.lookup(target, name, false);
        matches.retain(|(_, d)| !d.yields && d.parameters.iter().all(|p| !p.required));
        let member = Self::unique_result(&matches)?;
        self.method_result(target, member, budget)
    }

    pub(super) fn method_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        budget: &mut u8,
    ) -> Option<Receiver> {
        *budget = budget.checked_sub(1)?;
        if method.generated && method.ty.is_none() && !target.class && !method.name.ends_with('=') {
            let field = format!("@{}", method.name.trim_end_matches('?'));
            return self.field_type(target, &field);
        }
        self.summary_result(target, method, method.ty.as_ref()?, budget)
    }

    fn summary_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        summary: &Summary,
        budget: &mut u8,
    ) -> Option<Receiver> {
        match summary {
            Summary::Rescued(arms) => {
                let mut result = Results::default();
                for arm in arms {
                    let ty = self.summary_result(target, method, arm, budget)?;
                    if ty.class {
                        return None;
                    }
                    result.add(&ty.name, false)?;
                }
                result.finish()
            }
            Summary::Receiver => Some(target.clone()),
            Summary::Named(ty) => Some(Receiver {
                name: self.specialize(target, &method.owner, ty)?,
                class: false,
            }),
            Summary::Paths(paths) => self.path_result(target, method, paths, budget),
            Summary::NonNilGetter(name) => {
                let mut result = self.member_type(target, name, budget)?;
                result.name = result.name.strip_suffix('?')?.into();
                Some(result)
            }
            Summary::ClassCall { owner, name } => {
                let class = Receiver {
                    name: self.resolve_in(&method.owner, owner),
                    class: true,
                };
                if name == "new"
                    && self.methods(&class).filter(|(_, d)| d.name == "new").all(
                        |(_, d)| matches!(d.ty.as_ref(), Some(Summary::Named(ty)) if ty == "self"),
                    )
                {
                    return Some(Receiver {
                        name: class.name,
                        class: false,
                    });
                }
                let candidates = self.lookup(&class, name, true);
                self.method_result(&class, Self::unique_result(&candidates)?, budget)
            }
            Summary::Argument { .. } => None,
        }
    }

    fn path_result(
        &self,
        target: &Receiver,
        method: &Declaration,
        paths: &[Exit],
        budget: &mut u8,
    ) -> Option<Receiver> {
        let mut result = Results::default();
        for path in paths {
            let ty = match &path.source {
                Source::Member(name) => self.member_type(target, name, budget)?.name,
                Source::Constant(name) => {
                    let key = self.resolve_in(&method.owner, name);
                    let mut constants = self
                        .files
                        .iter()
                        .flat_map(|(_, index)| {
                            index
                                .constants
                                .get(&key)
                                .into_iter()
                                .flatten()
                                .map(|&id| &index.declarations[id])
                        })
                        .filter(|d| d.kind == 14);
                    let value = constants.next()?;
                    if constants.next().is_some() {
                        return None;
                    }
                    self.method_result(target, value, budget)?.name
                }
                Source::Index { member, optional } => {
                    let mut store = self.member_type(target, member, budget)?;
                    let nilable = *optional && store.name.ends_with('?');
                    if nilable {
                        store.name.pop();
                    }
                    if nilable {
                        result.add("Nil", path.discard_nil)?;
                    }
                    if store == *target && method.name == "[]" {
                        continue;
                    }
                    if let Some(value) = self.collection_element(&store) {
                        value
                    } else {
                        let indexers = self.lookup(&store, "[]", true);
                        self.method_result(&store, Self::unique_result(&indexers)?, budget)?
                            .name
                    }
                }
                Source::Literal(name) => name.to_string(),
            };
            result.add(&ty, path.discard_nil)?;
        }
        result.finish()
    }
}
