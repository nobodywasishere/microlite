//! A block that receives the original object can constrain that same
//! binding. Require all viable public implementations to agree on the
//! forwarding, including methods that never invoke their block.
use super::{Analysis, Call, Node};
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
            if block.kind() == "block_argument" {
                let Some(mut inner) = block
                    .named_child(0)
                    .filter(|n| n.kind() == "implicit_object_call")
                else {
                    continue;
                };
                // Only the first send of &.a.b is on the yielded object.
                while let Some(first) = inner.child_by_field_name("receiver") {
                    inner = first;
                }
                uses.push(inner);
            } else if let Some(params) = block.child_by_field_name("params")
                && params.named_child_count() == 1
                && let Some(id) = params.named_child(0)?.child_by_field_name("name")
                && id.kind() == "identifier"
            {
                uses.extend(self.receiver_uses(id)?);
            }
        }
        Some(())
    }
}
