//! Go to implementation follows the current program's declarations. The
//! receiver selects possible runtime types, then each type dispatches the call.
use super::{
    Analysis, Declaration, Node, Receiver, generics, in_text, named_key, super_calls, unions,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

type Target<'a> = (&'a str, &'a Declaration);

fn concrete_type(d: &Declaration) -> bool {
    matches!(d.kind, 5 | 10 | 23)
        && (d.generated
            || d.signature
                .split_whitespace()
                .take(3)
                .any(|word| matches!(word, "class" | "struct" | "enum")))
}

impl<'a> Analysis<'a> {
    // Look at types once per query. Only the active require graph and open
    // overlays participate. Reopened types share the same cached lineage.
    pub(super) fn concrete_implementors(&self, parent: &Receiver) -> Vec<Receiver> {
        let root = generics::base(&parent.name);
        if root.is_empty() || root == unions::UNKNOWN {
            return vec![];
        }
        let mut names = BTreeSet::new();
        for (_, file) in &self.files {
            for (name, ids) in &file.constants {
                if name != root && ids.iter().any(|&i| concrete_type(&file.declarations[i])) {
                    names.insert(name.as_str());
                }
            }
        }
        names
            .into_iter()
            .filter_map(|name| {
                let recv = Receiver {
                    name: name.to_owned(),
                    class: parent.class,
                };
                if !self.lineage(&recv).iter().any(|base| base == root)
                    || self.is_abstract_type(name)
                {
                    return None;
                }
                Some(recv)
            })
            .collect()
    }

    pub(crate) fn implementation(&self, byte: usize) -> Value {
        let Some(node) = self.token(byte) else {
            return json!([]);
        };
        if node.is_missing() || named_key(node) || in_text(node) || !self.doc.in_code(byte) {
            return json!([]);
        }
        let mut hits = self.implementation_targets(node, byte);
        hits.sort_by_key(|(uri, d)| (*uri, d.start));
        hits.dedup_by(|a, b| a.0 == b.0 && a.1.selection == b.1.selection);
        Value::Array(
            hits.into_iter()
                .map(|(uri, d)| json!({"uri":uri,"range":d.selection.json()}))
                .collect(),
        )
    }

    fn implementation_targets(&self, node: Node<'a>, byte: usize) -> Vec<Target<'_>> {
        if node.kind() == "constant" {
            let path = self.path_at(node, byte);
            let name = self.resolve_type(node, path);
            let mut hits = Vec::new();
            for part in unions::members(&name) {
                let root = self.resolve_path("", part, true);
                for child in self.concrete_implementors(&Receiver::from_member(&root)) {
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
                .files
                .iter()
                .filter(|(uri, _)| *uri == self.uri)
                .flat_map(|(_, index)| &index.declarations)
                .find(|d| d.kind == 6 && d.selection == selected)
            else {
                return vec![];
            };
            let parent = Receiver {
                name: base.owner.clone(),
                class: base.class_method,
            };
            let mut hits = Vec::new();
            for child in self.concrete_implementors(&parent) {
                for (uri, d) in self.lookup(&child, &base.name, false) {
                    if d.kind == 6
                        && !d.is_abstract()
                        && !d.private
                        && self.overrides(&child, d, base)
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
        let mut hits = Vec::new();
        for mut root in recv.alternatives().unwrap_or_else(|| vec![recv]) {
            root.name = self.resolve_path("", &root.name, true);
            let mut candidates = if super_calls::is_super(self.doc, expr) || name == "new" {
                Vec::new()
            } else {
                self.concrete_implementors(&root)
            };
            if root.class || !self.is_abstract_type(&root.name) {
                candidates.push(root);
            }
            for child in candidates {
                let mut methods = self.call_targets(expr, &child, &name, external);
                methods.retain(|(_, d)| d.kind == 6 && !d.is_abstract());
                hits.extend(self.applicable_overloads(expr, &child, methods));
            }
        }
        hits
    }
}
