//! Crystal looks up the enclosing method on an ancestor. Only lookup moves
//! up the hierarchy. An inherited body still runs with the original self.
use super::{Ctx, Declaration, Node, Receiver, ancestors};
pub(crate) use crate::index::calls::is_super;

fn takes_block(expr: Node) -> bool {
    expr.child_by_field_name("block").is_some()
        || expr.child_by_field_name("arguments").is_some_and(|args| {
            args.named_children(&mut args.walk())
                .any(|n| n.kind() == "block_argument")
        })
}

impl<'a> Ctx<'a> {
    pub(super) fn super_target(
        &self,
        recv: &Receiver,
        expr: Node,
    ) -> Option<(Receiver, String, bool)> {
        let enclosing = ancestors(expr).find(|n| n.kind() == "method_def")?;
        let name = self.doc.source(enclosing.child_by_field_name("name")?);
        let block = takes_block(expr);
        // Includes are visited last-in first-out, before the superclass.
        // A mixin without this method must not mask the next ancestor.
        let owner = self.method_scopes(recv).into_iter().skip(1).find(|owner| {
            self.owner_methods(owner.name.clone(), owner.class, false)
                .any(|(_, d)| {
                    d.name == name && d.macro_scope.is_none() && d.accepts_block() == block
                })
        })?;
        Some((owner, name.to_owned(), false))
    }

    pub(crate) fn call_targets(
        &self,
        expr: Node<'a>,
        target: &Receiver,
        name: &str,
        external: bool,
    ) -> Vec<(&str, &Declaration)> {
        let mut methods = self.lookup(target, name, external);
        if target.name.is_empty() {
            methods.retain(|(uri, d)| !d.private || *uri == self.uri);
            if methods.iter().any(|(_, d)| d.private)
                && let Some(call) = crate::parameters::Call::from_expr(self.doc, expr)
                && methods
                    .iter()
                    .any(|(_, d)| d.private && self.viable(&call, d, 0))
            {
                methods.retain(|(_, d)| d.private);
            }
        }
        if external {
            methods.retain(|(_, d)| self.accessible(expr, d));
        }
        if is_super(self.doc, expr) {
            let block = takes_block(expr);
            methods.retain(|(_, d)| {
                d.name == name
                    && d.macro_scope.is_none()
                    && d.accepts_block() == block
                    && (name != "initialize" || target.name == d.owner())
            });
        }
        methods
    }
}
