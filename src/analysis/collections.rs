use super::{Analysis, Receiver, returns::Results};
use crate::index::Declaration;
use tree_sitter::Node;

// A next or break can supply a different value before the last expression.
pub(super) fn exits_early(node: Node, budget: &mut usize) -> bool {
    if *budget == 0 || matches!(node.kind(), "next" | "break") {
        return true;
    }
    *budget -= 1;
    node.named_children(&mut node.walk())
        .any(|child| child.kind() != "block" && exits_early(child, budget))
}

impl<'a> Analysis<'a> {
    pub(super) fn collection_literal(
        &self,
        expr: Node<'a>,
        infer: impl Fn(Node<'a>) -> Option<String>,
    ) -> Option<String> {
        let annotation = |field| {
            let ty = expr
                .children_by_field_name(field, &mut expr.walk())
                .find(Node::is_named)?;
            Some(self.resolve_type(expr, self.doc.source(ty)))
        };
        if let Some(ty) = annotation("of") {
            return Some(format!("Array({ty})"));
        }
        if let Some(k) = annotation("of_key") {
            return Some(format!("Hash({k}, {})", annotation("of_value")?));
        }
        if expr.named_child_count() > 32 {
            return None;
        }
        let mut keys = Vec::new();
        let mut values = Vec::new();
        for child in expr
            .named_children(&mut expr.walk())
            .filter(|n| !n.is_extra())
        {
            if expr.kind() == "hash" {
                if child.kind() != "hash_entry" {
                    return None;
                }
                keys.push(infer(child.named_child(0)?)?);
                values.push(infer(child.named_child(1)?)?);
            } else {
                values.push(infer(child)?);
            }
        }
        let values = super::unions::join(values)?;
        if expr.kind() == "hash" {
            Some(format!("Hash({}, {values})", super::unions::join(keys)?))
        } else {
            Some(format!("Array({values})"))
        }
    }

    pub(crate) fn range_or_integer(&self, node: Node<'a>, depth: u8) -> Option<bool> {
        if node.kind() == "range" {
            return Some(true);
        }
        let ty = self.receiver(node, depth)?;
        if ty.class || ty.name.ends_with('?') {
            return None;
        }
        match ty.name.split('(').next()? {
            "Range" => Some(true),
            "Int" => Some(false),
            name if super::numbers::parent(name) == Some("Int") => Some(false),
            _ => None,
        }
    }

    pub(super) fn collection_result(
        &self,
        node: Node<'a>,
        target: &Receiver,
        method: &Declaration,
        depth: u8,
    ) -> Option<Receiver> {
        if node.has_error() || depth >= 24 {
            return None;
        }
        // The standard Indexable(T) delegates [] to fetch, which is
        // unannotated. Use its type parameter only for the index overload.
        if method.owner == "Indexable"
            && matches!(method.name.as_str(), "[]" | "[]?")
            && method.parameters.len() == 1
            && method.parameters[0].ty.as_deref() == Some("Int")
        {
            let mut name = self.specialize(target, &method.owner, "T")?;
            if name == "T" {
                return None;
            }
            if method.name == "[]?" && !name.ends_with('?') {
                name.push('?');
            }
            return Some(Receiver { name, class: false });
        }
        if method.owner != "Hash" {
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
