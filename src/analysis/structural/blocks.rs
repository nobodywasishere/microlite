//! A block that receives the original object can constrain that same
//! binding. Require all viable public implementations to agree on the
//! forwarding, including methods that never invoke their block.
use super::{Analysis, BTreeSet, Call, Node, Receiver, Requirement, unions};
use crate::index::{BlockInputs, ParameterKind, Summary};

impl<'a> Analysis<'a> {
    pub(super) fn forward_yielded_operations(&self, uses: &mut Vec<Node<'a>>) -> Option<()> {
        let mut remaining = 128usize;
        let mut i = 0;
        'usage: while i < uses.len() {
            let expr = uses[i];
            i += 1;
            if expr.child_by_field_name("block").is_none()
                && expr
                    .child_by_field_name("arguments")
                    .is_none_or(|args| !self.doc.source(args).contains('&'))
            {
                continue;
            }
            let Some(call) = Call::from_expr(self.doc, expr) else {
                continue;
            };
            let Some(block) = call.block else { continue };
            let name = self.call_name(expr, call.method);
            let mut yields_self = false;
            for (_, file) in &self.files {
                for d in file.instance_methods(&name) {
                    remaining = remaining.checked_sub(1)?;
                    if !self.accepts_operation(&call, d) {
                        continue;
                    }
                    match &d.block_inputs {
                        BlockInputs::Unused => continue,
                        BlockInputs::Sites(sites)
                            if sites.iter().all(|site| {
                                site.values.len() == 1
                                    && !site.values[0].splat
                                    && matches!(site.values[0].value, Summary::Receiver)
                            }) =>
                        {
                            yields_self = true
                        }
                        _ if d.parameters.iter().any(|p| {
                            p.kind == ParameterKind::Block
                                && p.ty
                                    .as_deref()
                                    .and_then(crate::analysis::blocks::signature)
                                    .is_some_and(|(inputs, _)| inputs == ["self"])
                        }) =>
                        {
                            yields_self = true
                        }
                        _ => continue 'usage,
                    }
                }
            }
            if !yields_self {
                continue;
            }
            uses.extend(self.yield_operations(block)?);
        }
        Some(())
    }

    // Only the first send of &.a.b is on the yielded object. Multiple
    // explicit parameters may destructure a tuple rather than bind it.
    fn yield_operations(&self, block: Node<'a>) -> Option<Vec<Node<'a>>> {
        if block.kind() == "block_argument" {
            if let Some(mut inner) = block
                .named_child(0)
                .filter(|n| n.kind() == "implicit_object_call")
            {
                while let Some(first) = inner.child_by_field_name("receiver") {
                    inner = first;
                }
                return Some(vec![inner]);
            }
        } else if let Some(params) = block.child_by_field_name("params")
            && params.named_child_count() == 1
            && let Some(id) = params.named_child(0)?.child_by_field_name("name")
            && id.kind() == "identifier"
        {
            return self.receiver_uses(id);
        }
        Some(vec![])
    }

    // A typed block exposes its input independently of the enclosing call.
    // Use only detached signatures, never the active receiver's pending slot.
    pub(super) fn supports_send(
        &self,
        receiver: &Receiver,
        call: &Call<'a>,
        name: &str,
        depth: u8,
    ) -> bool {
        if depth == 0 {
            return false;
        }
        if let Some(arms) = receiver.alternatives() {
            return arms
                .iter()
                .all(|arm| self.supports_send(arm, call, name, depth));
        }
        let mut methods = self.lookup(receiver, name, true);
        methods.retain(|(_, d)| !d.protected && self.accepts_operation(call, d));
        if methods.is_empty() {
            return false;
        }
        let Some(block) = call.block else { return true };
        // An overload which never invokes its block imposes no requirements
        // on a yielded value. An explicit block signature still applies.
        if methods.iter().all(|(_, d)| {
            matches!(d.block_inputs, BlockInputs::Unused)
                && !d
                    .parameters
                    .iter()
                    .any(|p| p.kind == ParameterKind::Block && p.ty.is_some())
        }) {
            return true;
        }
        let params = block.child_by_field_name("params");
        let count = params.map_or(1, |p| p.named_child_count());
        count <= 16
            && (0..count).all(|pos| {
                let uses = match params {
                    Some(params) => params
                        .named_child(pos)
                        .and_then(|param| param.child_by_field_name("name"))
                        .and_then(|id| self.receiver_uses(id)),
                    None => self.yield_operations(block),
                };
                let Some(uses) = uses else { return false };
                if uses.is_empty() {
                    return true;
                }
                let Some(input) =
                    self.block_input_for(None, receiver, methods.clone(), count, pos, 0)
                else {
                    return false;
                };
                uses.into_iter().all(|expr| {
                    let Some(send) = Call::from_expr(self.doc, expr) else {
                        return true;
                    };
                    let method = self.call_name(expr, send.method);
                    self.supports_send(&input, &send, &method, depth - 1)
                })
            })
    }

    // A shared interface can omit operations supplied separately by its
    // implementors. If it declares one abstractly, returning that interface
    // would point the operation at a requirement instead of an implementation.
    pub(super) fn supports_concrete_operations(
        &self,
        owner: &str,
        requirements: &[Requirement<'a>],
    ) -> bool {
        let receiver = Receiver::from_member(owner);
        requirements.iter().all(|req| {
            !self
                .lookup(&receiver, &req.name, true)
                .iter()
                .any(|(_, d)| {
                    d.signature.starts_with("abstract def ") && self.accepts_operation(&req.call, d)
                })
        })
    }

    // A common method is safe for navigation even when the enclosing
    // receiver has no unique nominal type. Overrides must remain ambiguous.
    pub(super) fn shared_operation(
        &self,
        req: &Requirement<'a>,
        matches: &BTreeSet<String>,
    ) -> Option<Receiver> {
        if !(2..=64).contains(&matches.len()) {
            return None;
        }
        let mut origin: Option<&crate::index::Declaration> = None;
        for owner in matches {
            let recv = Receiver::from_member(owner);
            let mut methods = self.lookup(&recv, &req.name, true);
            methods.retain(|(_, d)| !d.protected && self.accepts_operation(&req.call, d));
            let [(_, method)] = methods.as_slice() else {
                return None;
            };
            if method.signature.starts_with("abstract def ")
                || origin.is_some_and(|prev| !std::ptr::eq(prev, *method))
            {
                return None;
            }
            origin = Some(*method);
        }
        Some(Receiver::from_member(&unions::join([
            origin?.owner.as_str(),
            unions::UNKNOWN,
        ])?))
    }
}
