//! Crystal looks up the enclosing method on an ancestor. Only lookup moves
//! up the hierarchy. An inherited body still runs with the original self.
use super::{Analysis, Declaration, Document, Node, Receiver, ancestors};

pub(crate) fn is_super(doc: &Document, expr: Node) -> bool {
    if !doc.source(expr).starts_with("super") {
        return false;
    }
    let method = expr.child_by_field_name("method").unwrap_or(expr);
    doc.source(method) == "super"
        && expr.child_by_field_name("receiver").is_none()
        && method.prev_sibling().is_none_or(|n| n.kind() != "::")
        && !method
            .parent()
            .is_some_and(|n| n.child_by_field_name("name") == Some(method))
}

fn takes_block(expr: Node) -> bool {
    expr.child_by_field_name("block").is_some()
        || expr.child_by_field_name("arguments").is_some_and(|args| {
            args.named_children(&mut args.walk())
                .any(|n| n.kind() == "block_argument")
        })
}

impl Analysis<'_> {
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
        let owner = self.lineage(recv).into_iter().skip(1).find(|owner| {
            self.owner_methods(owner.clone(), recv.class, false)
                .any(|(_, d)| {
                    d.name == name && d.macro_scope.is_none() && d.accepts_block() == block
                })
        })?;
        Some((
            Receiver {
                name: owner,
                class: recv.class,
            },
            name.to_owned(),
            false,
        ))
    }

    pub(crate) fn call_targets(
        &self,
        expr: Node,
        target: &Receiver,
        name: &str,
        external: bool,
    ) -> Vec<(&str, &Declaration)> {
        let mut methods = self.lookup(target, name, external);
        if external {
            methods.retain(|(_, d)| self.accessible(expr, d));
        }
        if is_super(self.doc, expr) {
            let block = takes_block(expr);
            methods.retain(|(_, d)| {
                d.name == name
                    && d.macro_scope.is_none()
                    && d.accepts_block() == block
                    && (name != "initialize" || d.owner == target.name)
            });
        }
        methods
    }
}
