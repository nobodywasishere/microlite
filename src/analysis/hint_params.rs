use super::{Analysis, Node, Receiver, returns::Results};
use crate::{document::Document, parameters::argument_for};
use std::collections::BTreeMap;

// A hint request can cover every parameter in a file. Collect candidate
// calls once, and resolve only those with the requested method name.
fn calls(doc: &Document) -> BTreeMap<&str, Vec<Node<'_>>> {
    let mut calls = BTreeMap::<_, Vec<_>>::new();
    let mut cursor = doc.tree.walk();
    loop {
        let node = cursor.node();
        if node.kind() == "call"
            && let Some(id) = node.child_by_field_name("method")
            && id.kind() == "identifier"
        {
            calls.entry(doc.source(id)).or_default().push(node);
        }
        if node.is_named() && !node.kind().starts_with("macro_") && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return calls;
            }
        }
    }
}

impl<'a> Analysis<'a> {
    pub(super) fn hint_parameter(&self, param: Node<'a>) -> Option<Receiver> {
        let params = param.parent()?;
        let method = params.parent()?;
        if method.kind() == "block" {
            return Some(Receiver {
                name: self.block_parameter_type(param, 0)?,
                class: false,
            });
        }
        // A single argument is not the type of a splat, keyword tuple or proc.
        if method.kind() != "method_def" || param.kind() != "param" {
            return None;
        }
        let id = param.child_by_field_name("name")?;
        let owner = self.implicit(param);
        // An explicit instance field annotation survives overloaded constructors.
        if !owner.class && id.kind() == "instance_var" && self.typed_field(id) {
            return self.field_type(&owner, self.doc.source(id));
        }
        let mut types = Results::default();
        let default = param
            .children_by_field_name("default", &mut param.walk())
            .find(Node::is_named);
        if let Some(value) = default {
            self.hint_argument(value, &mut types)?;
        }

        let name = self.doc.source(method.child_by_field_name("name")?);
        let ctor = name == "initialize" && !owner.class && !owner.name.is_empty();
        let called = if ctor { "new" } else { name };
        let calls = self.hint_calls.get_or_init(|| calls(self.doc));
        if let Some(sites) = calls.get(called) {
            let target = Receiver {
                class: owner.class || ctor,
                ..owner
            };
            let methods = self.lookup(&target, called, false);
            let [(_, declaration)] = methods.as_slice() else {
                return None;
            };
            if declaration.name != name || declaration.owner != target.name {
                return None;
            }
            let index = params
                .named_children(&mut params.walk())
                .filter(|p| p.child_by_field_name("name").is_some())
                .position(|p| p == param)?;
            // Never infer from a truncated prefix or an ambiguous call.
            if sites.len() > 64 {
                return None;
            }
            for &call in sites {
                let Some((recv, _, external)) = self.dispatch(call, 0) else {
                    continue;
                };
                // A subclass or alias can reach the same method. A local
                // override with the same name is a different declaration.
                if recv != target {
                    let candidates = self.lookup(&recv, called, external);
                    if !candidates
                        .iter()
                        .any(|(_, d)| std::ptr::eq(*d, *declaration))
                    {
                        continue;
                    }
                    if candidates.len() != 1 {
                        return None;
                    }
                }
                if let Some(value) = argument_for(self.doc, call, declaration, index)? {
                    self.hint_argument(value, &mut types)?;
                }
            }
        }
        types
            .finish()
            .filter(|ty| ty.name != "Nil" || default.is_none())
    }

    fn hint_argument(&self, value: Node<'a>, types: &mut Results) -> Option<()> {
        // Follow locals and forwarded arguments through the request cache.
        // A cycle, unknown value or conflicting type leaves the hint unknown.
        let ty = self.hint_type(value)?;
        if ty.class || ty.name.is_empty() {
            return None;
        }
        types.add(&ty.name, false)
    }
}
