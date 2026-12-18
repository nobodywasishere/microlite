use super::{Ctx, Receiver, unions};
use crate::types::collection_literal;
use crate::{index::Declaration, parameters::argument_for};
use microlite_types::Limits;
use tree_sitter::Node;

impl<'a> Ctx<'a> {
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
        collection_literal(&self.paths, expr, |child| self.hint_type(child))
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
            let range = match super::generics::base(arm) {
                unions::UNKNOWN => continue,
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
        Some(match method.owner() {
            "Indexable"
                if method.name == "fetch"
                    || (method.parameters.len() == 1
                        && method.parameters[0].ty.as_deref() == Some("Int")) =>
            {
                let ty = self.specialize(target, method.owner(), "T")?;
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
        if node.has_error() || Limits::expression(depth) {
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
                let mut result = unions::Results::new(&self.paths);
                result.add(&element, false)?;
                result.add_type(fallback)?;
                return result.finish();
            }
            _ => return None,
        };
        Some(self.paths.instance(&name))
    }
}
