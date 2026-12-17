use super::{Analysis, Receiver, unions};
use crate::analysis::unions::UNKNOWN;
use crate::{index::Declaration, parameters::argument_for};
use tree_sitter::Node;

// Share the same joins between live hints and closed-file summaries.
pub(crate) fn collection_literal<'a>(
    expr: Node<'a>,
    mut infer: impl FnMut(Node<'a>) -> Option<Receiver>,
) -> Option<String> {
    if !(1..=32).contains(&expr.named_child_count()) {
        return None;
    }
    if expr.kind() == "range" {
        // Omitted endpoints are Nil. An endpoint with no inferred type is unknown.
        let mut endpoint = |field| match expr.child_by_field_name(field) {
            Some(node) => super::hints::display(infer(node)),
            None => "Nil".to_owned(),
        };
        return Some(format!("Range({}, {})", endpoint("begin"), endpoint("end")));
    }
    let mut keys = unions::Results::default();
    let mut values = unions::Results::default();
    for child in expr
        .named_children(&mut expr.walk())
        .filter(|n| !n.is_extra())
    {
        if expr.kind() == "hash" {
            if child.kind() != "hash_entry" {
                return None;
            }
            keys.add_type(infer(child.named_child(0)?))?;
            values.add_type(infer(child.named_child(1)?))?;
        } else {
            values.add_type(infer(child))?;
        }
    }
    let values = values.name().unwrap_or_else(|| UNKNOWN.into());
    if expr.kind() == "hash" {
        let keys = keys.name().unwrap_or_else(|| UNKNOWN.into());
        Some(format!("Hash({keys}, {values})"))
    } else {
        Some(format!("Array({values})"))
    }
}

impl<'a> Analysis<'a> {
    pub(super) fn collection_literal(&self, expr: Node<'a>) -> Option<String> {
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
        collection_literal(expr, |child| self.hint_type(child))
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

    pub(super) fn index_element(&self, target: &Receiver, method: &Declaration) -> Option<String> {
        // The SDK delegates indexed reads to fetch. A miss either raises,
        // returns Nil, or contributes the value of a fallback argument/block.
        Some(match method.owner.as_str() {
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
        })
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
        let element = self.index_element(target, method)?;
        argument_for(self.doc, node, method, 0)??;
        let name = match method.name.as_str() {
            "[]" => element,
            "[]?" => unions::optional(&element)?,
            "fetch" => {
                let fallback = match node.child_by_field_name("block") {
                    Some(block) => self.block_result(block),
                    None => self.hint_type(argument_for(self.doc, node, method, 1)??),
                };
                let mut result = unions::Results::default();
                result.add(&element, false)?;
                result.add_type(fallback)?;
                return result.finish();
            }
            _ => return None,
        };
        Some(Receiver { name, class: false })
    }
}
