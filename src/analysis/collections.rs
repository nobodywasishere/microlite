use super::{Analysis, Receiver, returns::Results};
use crate::index::Declaration;
use tree_sitter::Node;

// A next or break can supply a different value before the last expression.
fn exits_early(node: Node, budget: &mut usize) -> bool {
    if *budget == 0 || matches!(node.kind(), "next" | "break") {
        return true;
    }
    *budget -= 1;
    node.named_children(&mut node.walk())
        .any(|child| child.kind() != "block" && exits_early(child, budget))
}

impl<'a> Analysis<'a> {
    pub(super) fn collection_result(
        &self,
        node: Node<'a>,
        target: &Receiver,
        method: &Declaration,
        depth: u8,
    ) -> Option<Receiver> {
        if method.owner != "Hash" || node.has_error() || depth >= 24 {
            return None;
        }
        let args = node.child_by_field_name("arguments")?;
        let mut key = false;
        let mut default = None;
        for arg in args
            .named_children(&mut args.walk())
            .filter(|a| a.kind() != "comment")
        {
            let (name, value) = match arg.kind() {
                "splat" | "double_splat" | "out" => return None,
                "named_expr" => (
                    self.doc.source(arg.child_by_field_name("name")?),
                    arg.named_child(1)?,
                ),
                _ => (if key { "default" } else { "key" }, arg),
            };
            match name {
                "key" if !key => key = true,
                "default" if default.is_none() => default = Some(value),
                _ => return None,
            }
        }
        if !key {
            return None;
        }
        let ty = self.collection_element(target)?;
        let mut value = Results::default();
        value.add(&self.resolve_type(node, &ty), false)?;
        match (
            method.name.as_str(),
            default,
            node.child_by_field_name("block"),
        ) {
            ("[]", None, None) => {}
            ("[]?", None, None) => value.add("Nil", false)?,
            ("fetch", Some(fallback), None) => self.hash_miss(&mut value, fallback, depth)?,
            ("fetch", None, Some(block)) if block.kind() == "block" => {
                if exits_early(block, &mut 256) {
                    return None;
                }
                let success = block.child_by_field_name("else").unwrap_or(block);
                for branch in std::iter::once(success)
                    .chain(block.children_by_field_name("rescue", &mut block.walk()))
                {
                    let body = branch.child_by_field_name("body")?;
                    let tail = body
                        .named_children(&mut body.walk())
                        .filter(|n| n.kind() != "comment")
                        .last()?;
                    self.hash_miss(&mut value, tail, depth)?;
                }
            }
            _ => return None,
        }
        value.finish()
    }

    // A miss can return something unrelated to V. Keep the common type only
    // when the hit and every returning alternative agree, modulo nilability.
    fn hash_miss(&self, value: &mut Results, expr: Node<'a>, depth: u8) -> Option<()> {
        let expr = if expr.kind() == "assign" {
            let mut cursor = expr.walk();
            let mut rhs = expr
                .children_by_field_name("rhs", &mut cursor)
                .filter(Node::is_named);
            let single = rhs.next()?;
            if rhs.next().is_some() {
                return None;
            }
            single
        } else {
            expr
        };
        if (expr.kind() == "call"
            && expr.child_by_field_name("receiver").is_none()
            && expr
                .child_by_field_name("method")
                .is_some_and(|m| self.doc.source(m) == "raise"))
            || (expr.kind() == "identifier"
                && self.doc.source(expr) == "raise"
                && self.binding(expr, "raise").is_none())
        {
            return Some(());
        }
        let other = self.receiver(expr, depth + 1)?;
        if other.class {
            return None;
        }
        value.add(&other.name, false)
    }
}
