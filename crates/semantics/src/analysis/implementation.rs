//! Go to implementation follows the current program's declarations. The
//! receiver selects possible runtime types, then each type dispatches the call.
use super::{Ctx, Declaration, Node, Receiver, generics, in_text, named_key, super_calls, unions};
use microlite_index::DeclarationKind;
use std::collections::BTreeSet;

type Target<'a> = (&'a str, &'a Declaration);

fn concrete_type(d: &Declaration) -> bool {
    d.is_class() || d.is_struct() || d.kind == DeclarationKind::Enum
}

impl<'a> Ctx<'a> {
    // Only the active require graph and open overlays participate.
    // Reopened types share the same cached lineage.
    pub(super) fn implementation_types(&self) -> BTreeSet<&str> {
        self.depend_on_all_members();
        let mut names = BTreeSet::new();
        for (_, file) in &self.program.files {
            for (name, ids) in file.constants.iter() {
                if ids.iter().any(|&i| concrete_type(&file.declarations[i])) {
                    names.insert(name);
                }
            }
        }
        names
    }

    pub(super) fn concrete_implementors(&self, parent: &Receiver) -> Vec<Receiver> {
        let root = generics::base(&parent.name);
        if root.is_empty() || root == unions::UNKNOWN {
            return vec![];
        }
        self.implementation_types()
            .into_iter()
            .filter(|&name| name != root)
            .filter_map(|name| {
                let recv = Receiver {
                    name: self.paths.typed(name),
                    class: parent.class,
                };
                if !self.lineage(&recv).iter().any(|base| base == root)
                    || self.is_abstract_type(name)
                {
                    return None;
                }
                // Crystal predeclares Tuple(*T), so its source names no
                // parameters to bind. A tuple can hold any element type.
                if name == "Tuple" {
                    return Some(recv);
                }
                Some(Receiver {
                    name: self
                        .paths
                        .typed(&self.implementing_type(name, &parent.name)?),
                    ..recv
                })
            })
            .collect()
    }

    // A body must accept the contract's arguments. It may accept broader
    // types or additional optional arguments. Use call dispatch's own slot
    // mapping so positional, keyword and splat arguments stay consistent.
    fn implements_contract(&self, child: &Receiver, d: &Declaration, base: &Declaration) -> bool {
        use crate::{index::ParameterKind::*, parameters::map_slots};
        if d.accepts_block() != base.accepts_block() {
            return false;
        }
        let args: Vec<_> = base.parameters.iter().filter(|p| p.kind != Block).collect();
        let labels = args
            .iter()
            .map(|p| matches!(p.kind, Named | Keywords).then_some(p.name.as_str()));
        let Some(slots) = map_slots(d, labels, true) else {
            return false;
        };
        args.into_iter().zip(slots).all(|(arg, slot)| {
            let param = &d.parameters[slot];
            if (!arg.required && param.required)
                || (matches!(arg.kind, Splat | Keywords) && param.kind != arg.kind)
            {
                return false;
            }
            let Some(ty) = param.ty.as_deref().filter(|t| *t != unions::UNKNOWN) else {
                return true;
            };
            let Some(expected) = arg
                .ty
                .as_deref()
                .and_then(|t| self.specialize(child, base.owner(), t))
            else {
                return false;
            };
            self.specialize(child, d.owner(), ty)
                .is_some_and(|accepted| {
                    unions::members(&expected)
                        .into_iter()
                        .all(|t| self.resolved_rank(t, &accepted) > 0)
                })
        })
    }

    // A local factory can promise an interface but return a concrete
    // implementation. Use that evidence only for definition navigation.
    pub(super) fn factory_receiver(&self, node: Node<'a>) -> Option<Receiver> {
        let recv = node.parent()?.child_by_field_name("receiver")?;
        let call = self.single_write(recv)?;
        let method = call.child_by_field_name("method").unwrap_or(call);
        let targets = self.call_edges(method);
        let [(uri, factory)] = targets.as_slice() else {
            return None;
        };
        if *uri != self.uri || factory.generated || factory.kind != DeclarationKind::Method {
            return None;
        }
        let def = self.local_body(factory).value?;
        if def.has_error()
            || def.child_by_field_name("type").is_none()
            || def
                .named_children(&mut def.walk())
                .any(|n| matches!(n.kind(), "rescue" | "ensure" | "else"))
        {
            return None;
        }
        let body = def.child_by_field_name("body")?;
        if body.named_child_count() != 1 {
            return None;
        }
        let (class, _) = self.implicit_constructor(body.named_child(0)?)?;
        Some(Receiver {
            name: class.name,
            class: false,
        })
    }

    pub fn implementations_at(&self, byte: usize) -> Vec<Target<'_>> {
        let Some(node) = self.token(byte) else {
            return vec![];
        };
        if node.is_missing() || named_key(node) || in_text(node) || !self.doc.in_code(byte) {
            return vec![];
        }
        self.implementation_targets(node, byte)
    }

    fn implementation_targets(&self, node: Node<'a>, byte: usize) -> Vec<Target<'_>> {
        if node.kind() == "constant" {
            let path = self.path_at(node, byte);
            let ty = node.parent().filter(|p| {
                p.kind() == "generic_instance_type"
                    && p.named_child(0) == Some(node)
                    && path == self.doc.source(node)
            });
            let name = self.resolve_type(node, ty.map_or(path, |n| self.doc.source(n)));
            let mut hits = Vec::new();
            for part in unions::members(&name) {
                let root = self.resolve_path("", part, true);
                for child in self.concrete_implementors(&self.paths.member(&root)) {
                    if let Some(target) = self
                        .constant_targets(generics::base(&child.name))
                        .into_iter()
                        .find(|(_, d)| concrete_type(d))
                    {
                        hits.push(target);
                    }
                }
            }
            return hits;
        }
        if !matches!(node.kind(), "identifier" | "operator") || self.doc.macro_context(node) {
            return vec![];
        }
        if node
            .parent()
            .is_some_and(|p| p.child_by_field_name("name") == Some(node))
        {
            let selected = self.doc.span(node);
            let Some(base) = self
                .program
                .files
                .iter()
                .filter(|(uri, _)| *uri == self.uri)
                .flat_map(|(_, index)| &index.declarations)
                .find(|d| d.kind == DeclarationKind::Method && d.selection == selected)
            else {
                return vec![];
            };
            let parent = Receiver {
                name: self.paths.typed(base.owner()),
                class: base.class_method,
            };
            let mut hits = Vec::new();
            let ancestors = self.lineage(&parent);
            for mut child in self.concrete_implementors(&parent) {
                // Compare the two signatures with the same free variables.
                if let Some(params) = self.type_parameters(&child.name) {
                    child.name =
                        self.paths
                            .typed(&format!("{}({})", child.name, params.join(", ")));
                }
                for (uri, d) in self.lookup(&child, &base.name, false) {
                    if d.kind == DeclarationKind::Method
                        && !d.is_abstract()
                        && !d.private
                        && (!d.protected || base.protected)
                        && !ancestors.iter().any(|name| name == d.owner())
                        && self.implements_contract(&child, d, base)
                    {
                        hits.push((uri, d));
                    }
                }
            }
            return hits;
        }
        if self.local(node).is_some() {
            return vec![];
        }
        let expr = node
            .parent()
            .filter(|p| p.child_by_field_name("method") == Some(node))
            .unwrap_or(node);
        if let Some(found) = self.structural_implementations(expr) {
            return found;
        }
        let Some((recv, name, external)) = self.dispatch(expr, 0) else {
            return vec![];
        };
        // A named metaclass and super have a fixed dispatch target. A
        // parameter restricted to Base.class can still be a subclass.
        let fixed = super_calls::is_super(self.doc, expr)
            || recv.class
                && expr
                    .child_by_field_name("receiver")
                    .is_some_and(|r| matches!(r.kind(), "constant" | "generic_instance_type"));
        let mut hits = Vec::new();
        for mut root in recv.alternatives(&self.paths).unwrap_or_else(|| vec![recv]) {
            root.name = self.paths.typed(&self.resolve_path("", &root.name, true));
            let mut candidates = if fixed || name == "new" {
                Vec::new()
            } else {
                self.concrete_implementors(&root)
            };
            if fixed || root.class || !self.is_abstract_type(&root.name) {
                candidates.push(root);
            }
            for child in candidates {
                let mut methods = self.call_targets(expr, &child, &name, external);
                methods.retain(|(_, d)| d.kind == DeclarationKind::Method && !d.is_abstract());
                hits.extend(self.applicable_overloads(expr, &child, methods));
            }
        }
        hits
    }
}
