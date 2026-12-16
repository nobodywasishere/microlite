use super::{Analysis, Receiver, unions};
use crate::{index::Declaration, parameters::argument_for};
use tree_sitter::Node;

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
        let values = unions::join(values)?;
        if expr.kind() == "hash" {
            Some(format!("Hash({}, {values})", unions::join(keys)?))
        } else {
            Some(format!("Array({values})"))
        }
    }

    pub(crate) fn range_or_integer(&self, node: Node<'a>, depth: u8) -> Option<bool> {
        if node.kind() == "range" {
            return Some(true);
        }
        let ty = self.receiver(node, depth)?;
        if ty.class {
            return None;
        }
        let mut kind = None;
        for arm in unions::members(&ty.name) {
            let range = match arm.split('(').next()? {
                "Range" => true,
                "Int" => false,
                name if super::numbers::parent(name) == Some("Int") => false,
                _ => return None,
            };
            if kind.is_some_and(|k| k != range) {
                return None;
            }
            kind = Some(range);
        }
        kind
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
        // The SDK delegates indexed reads to fetch. A miss either raises,
        // returns Nil, or contributes the value of a fallback argument/block.
        let element = match method.owner.as_str() {
            "Indexable"
                if method.name == "fetch"
                    || (method.parameters.len() == 1
                        && method.parameters[0].ty.as_deref() == Some("Int")) =>
            {
                let ty = self.specialize(target, &method.owner, "T")?;
                if ty == "T" {
                    return None;
                }
                ty
            }
            "Hash" => self.collection_element(target)?,
            _ => return None,
        };
        argument_for(self.doc, node, method, 0)??;
        let name = match method.name.as_str() {
            "[]" => element,
            "[]?" => unions::optional(&element)?,
            "fetch" => {
                let fallback = match node.child_by_field_name("block") {
                    Some(block) => self.block_result(block)?,
                    None => self.hint_type(argument_for(self.doc, node, method, 1)??)?,
                };
                if fallback.class {
                    return None;
                }
                unions::join([element, fallback.name])?
            }
            _ => return None,
        };
        Some(Receiver { name, class: false })
    }
}
