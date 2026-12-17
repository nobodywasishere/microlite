//! Structural requirements come from operations on one binding in this
//! method. The visible program supplies possible implementations, never a
//! closed universe of types. Even a unique witness stays partial.
mod mixins;

use super::{Analysis, Node, Receiver, ancestors, unions};
use crate::{index::Declaration, parameters::Call};
use std::collections::BTreeSet;

impl<'a> Analysis<'a> {
    pub(super) fn structural_receiver(&self, id: Node<'a>) -> Option<Receiver> {
        if self.renaming || id.kind() != "identifier" || self.expansion.is_some() {
            return None;
        }
        // Each assignment starts a fresh slot. Only reads whose reaching
        // write is this exact binding may constrain it.
        let scope =
            ancestors(id).find(|n| matches!(n.kind(), "method_def" | "block" | "macro_def"))?;
        if scope.kind() == "macro_def" {
            return None;
        }
        let body = scope.child_by_field_name("body")?;
        let write = (id.parent()?.kind() == "assign").then_some(id);
        let spelling = self.doc.source(id);
        let source = self.doc.source(body);
        if source.len() > 65536 || spelling.is_empty() {
            return None;
        }

        let mut requirements = Vec::new();
        let mut remaining = 1024usize;
        for (offset, _) in source.match_indices(spelling) {
            let start = body.start_byte() + offset;
            let Some(read) = body.named_descendant_for_byte_range(start, start + spelling.len())
            else {
                continue;
            };
            if read.start_byte() != start
                || read.end_byte() != start + spelling.len()
                || read.kind() != "identifier"
            {
                continue;
            }
            let expr = read.parent()?;
            if expr.child_by_field_name("receiver") != Some(read)
                || self.local(read) != Some(id)
                || ancestors(expr)
                    .take_while(|&n| n != scope)
                    .any(|n| n.kind().starts_with("macro_"))
                || self.doc.writes_before(body, read, &mut 512).as_deref() != Some(&[write])
                || !self
                    .doc
                    .guards_at(
                        Some(id),
                        read,
                        spelling,
                        |n, _| n.kind() == "identifier" && self.doc.source(n) == spelling,
                        |_| false,
                    )
                    .is_empty()
            {
                continue;
            }
            let Some(call) = Call::from_expr(self.doc, expr) else {
                continue;
            };
            let name = self.call_name(expr, call.method);
            if matches!(
                name.as_str(),
                "is_a?" | "responds_to?" | "nil?" | "as" | "as?"
            ) {
                continue;
            }
            let mut owners = BTreeSet::new();
            let mut declared = false;
            for (_, file) in self.files.iter() {
                for d in file.instance_methods(&name) {
                    remaining = remaining.checked_sub(1)?;
                    declared = true;
                    if self.accepts_operation(&call, d) {
                        owners.insert(d.owner.as_str());
                    }
                }
            }
            // A missing declaration (including a half-typed name) says
            // nothing. A known operation with no matching shape conflicts.
            if !declared {
                continue;
            }
            if owners.is_empty() || requirements.len() == 32 {
                return None;
            }
            requirements.push((name, call, owners));
        }
        // Include declarations can be the only place two independent
        // parts of a contract meet. Verify owners using normal lookup so
        // reopenings and overrides obey the same rules as navigation.
        let mut candidates = BTreeSet::new();
        for (_, _, owners) in &requirements {
            candidates.extend(owners.iter().map(|s| s.to_string()));
        }
        if candidates.len() > 1
            && requirements
                .iter()
                .any(|(name, ..)| *name != requirements[0].0)
        {
            self.add_mixin_candidates(&mut candidates)?;
        }
        let mut matches = BTreeSet::new();
        for name in candidates {
            let recv = Receiver::from_member(&name);
            let lineage = self.lineage(&recv);
            if requirements.iter().all(|(member, call, owners)| {
                lineage.iter().any(|s| owners.contains(s.as_str()))
                    && self.lookup(&recv, member, true).into_iter().any(|(_, d)| {
                        owners.contains(d.owner.as_str()) && self.accepts_operation(call, d)
                    })
            }) {
                matches.insert(name);
            }
        }

        // A descendant adding no required capability is not a second
        // independent solution. Keep the least restrictive contract.
        let mut roots = matches.iter().filter(|name| {
            !self
                .lineage(&Receiver::from_member(name))
                .iter()
                .skip(1)
                .any(|parent| matches.contains(parent))
        });
        let found = roots.next()?;
        if roots.next().is_some() {
            return None;
        }
        Some(Receiver::from_member(&unions::join([
            found.as_str(),
            unions::UNKNOWN,
        ])?))
    }

    // Only use independent argument evidence. Asking for the type of
    // another expression here can lead straight back to the open slot.
    fn accepts_operation(&self, call: &Call<'a>, method: &Declaration) -> bool {
        let Some(slots) = call.mapping(method, true) else {
            return false;
        };
        call.args.iter().zip(slots).all(|(arg, slot)| {
            let Some(wanted) = method.parameters[slot].ty.as_deref() else {
                return true;
            };
            let value = if arg.name.is_some() {
                arg.node.named_child(1).unwrap_or(arg.node)
            } else {
                arg.node
            };
            let Some(actual) = super::literal_type(self.doc, value) else {
                return true;
            };
            if wanted == unions::UNKNOWN
                || super::forall::mentions(method, wanted)
                || wanted
                    .split(super::forall::separator)
                    .any(|v| self.type_parameter(&method.owner, v).is_some())
            {
                return true;
            }
            let restriction = self.resolve_in(&method.owner, wanted);
            self.resolved_rank(actual, &restriction) > 0
                || actual == "Symbol" && self.enum_cast(value, &method.owner, wanted)
        })
    }
}
