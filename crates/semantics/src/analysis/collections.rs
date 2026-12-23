use super::{Ctx, Receiver, unions};
use crate::types::{collection_literal, generics, named_collection, numbers};
use crate::{index::Declaration, parameters::argument_for};
use microlite_index::{DeclarationKind, ParameterKind};
use microlite_types::Limits;
use tree_sitter::Node;

impl<'a> Ctx<'a> {
    pub(super) fn collection_literal(&self, expr: Node<'a>) -> Option<String> {
        let annotation = |field| {
            let ty = expr
                .children_by_field_name(field, &mut expr.walk())
                .find(Node::is_named)?;
            Some(self.doc.source(ty))
        };
        if let Some(ty) = annotation("of") {
            return Some(self.resolve_type(expr, &format!("::Array({ty})")));
        }
        if let Some(k) = annotation("of_key") {
            return Some(
                self.resolve_type(expr, &format!("::Hash({k}, {})", annotation("of_value")?)),
            );
        }
        collection_literal(&self.paths, expr, |child| self.hint_type(child))
    }

    // A named literal calls the written type's constructor. Crystal
    // injects typeof(element...) only for an uninstantiated generic.
    pub(super) fn named_collection_literal(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        if expr.has_error() {
            return None;
        }
        let name = self.type_expression(expr.child_by_field_name("name")?)?;
        let owner = generics::base(&name);
        if !self
            .constant_targets(owner)
            .iter()
            .any(|(_, d)| matches!(d.kind, DeclarationKind::Class | DeclarationKind::Struct))
        {
            return None;
        }
        let class = if name == owner
            && let Some(params) = self.type_parameters(owner)
        {
            let items = expr.child_by_field_name("values")?;
            let arity = if items.kind() == "hash" { 2 } else { 1 };
            if params.len() != arity || items.named_child_count() == 0 {
                return None;
            }
            named_collection(&self.paths, owner, items, |item| self.hint_type(item))?
        } else {
            name
        };
        self.member_type(
            &self.paths.class(&class),
            "new",
            true,
            0,
            None,
            &mut Limits::summary_budget(depth)?,
        )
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

    // These collection interfaces expose their element in their sole type
    // argument. Follow the include edges to obtain its actual binding.
    pub(super) fn element_argument(&self, target: &Receiver, owner: &str) -> Option<String> {
        if target.class {
            return None;
        }
        let concrete = self.as_ancestor(&target.name, owner)?;
        let (_, args) = generics::applied(&concrete)?;
        let [element] = args.as_slice() else {
            return None;
        };
        Some((*element).to_owned())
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
                self.element_argument(target, method.owner())?
            }
            "Hash" => self.collection_element(target)?,
            _ => return None,
        })
    }

    // Without an initial value, the SDK starts from the identity of the
    // element or block type and rejects unions. Adding or multiplying
    // two equal numeric types keeps the type.
    fn folded_result(
        &self,
        node: Node<'a>,
        target: &Receiver,
        method: &Declaration,
        depth: u8,
    ) -> Option<Receiver> {
        if method
            .parameters
            .iter()
            .any(|p| p.kind != ParameterKind::Block)
        {
            return None;
        }
        let value = if method.yields {
            self.passed_block_result(node, depth)?
        } else {
            self.paths
                .instance(&self.element_argument(target, method.owner())?)
        };
        (!value.class && numbers::parent(&value.name).is_some_and(|kind| kind != "Number"))
            .then_some(value)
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
        if method.owner() == "Enumerable" && matches!(method.name.as_str(), "sum" | "product") {
            return self.folded_result(node, target, method, depth);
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
