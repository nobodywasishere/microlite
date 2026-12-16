//! Guarded rename. A reference result may be partial. An edit must have
//! one editable declaration and one unambiguous answer at every affected use.
use super::{Analysis, Server, Symbol, in_text, named_key};
use crate::{
    analysis::{ancestors, constant, unions},
    document::Document,
    project::Project,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) type Checked<T> = Result<T, &'static str>;
const AMBIGUOUS: &str = "Rename requires one unambiguous workspace declaration";
const CONFLICT: &str = "The new name may hide or conflict with an existing binding";
const INCOMPLETE: &str = "Cannot safely rename while a possible reference is unresolved";
const RESERVED: &str = "abstract alias alignof annotation as as? asm begin break case class def do else elsif end ensure enum extend false for fun if in include instance_alignof instance_sizeof is_a? lib macro module next nil nil? of offsetof out pointerof private protected require rescue responds_to? return select self sizeof struct super then true type typeof uninitialized union unless until verbatim when while with yield _ __FILE__ __DIR__ __LINE__ __END_LINE__ previous_def";

fn valid(name: &str, is_constant: bool, method: bool) -> bool {
    let stem = if method {
        name.strip_suffix(['?', '!']).unwrap_or(name)
    } else {
        name
    };
    !RESERVED.split_whitespace().any(|s| s == name)
        && (!method || !matches!(name, "new" | "initialize" | "method_missing" | "finalize"))
        && stem.chars().next().is_some_and(|c| {
            if is_constant {
                c.is_uppercase()
            } else {
                c == '_' || c.is_lowercase() || (c >= '\u{a0}' && !c.is_uppercase())
            }
        })
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || (c >= '\u{a0}' && !c.is_whitespace()))
}

impl Server {
    fn editable(&self, uri: &str) -> bool {
        !self
            .stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root))
            && (self.projects.is_empty() || Project::find(&self.projects, uri).is_some())
            && self.source(uri).is_some()
    }

    pub(crate) fn rename(
        &self,
        uri: &str,
        doc: &Document,
        byte: usize,
        name: Option<&str>,
    ) -> Checked<Value> {
        if self.indexing {
            return Err("Rename requires a complete workspace index");
        }
        let analysis = Analysis::new(uri, doc, self.reachable(uri));
        let symbol = analysis.symbol(byte, self, None).ok_or(AMBIGUOUS)?;
        let [target] = symbol.targets.as_slice() else {
            return Err(AMBIGUOUS);
        };
        let path = target["uri"].as_str().ok_or(AMBIGUOUS)?;
        if !self.editable(uri) || !self.editable(path) {
            return Err("Cannot edit a standard library or external declaration");
        }

        let mut replacement = None;
        let mut is_constant = false;
        if symbol.local {
            let node = analysis
                .token(doc.offset(&target["range"]["start"]).ok_or(AMBIGUOUS)?)
                .ok_or(AMBIGUOUS)?;
            if let Some(param) = node.parent()
                && param.kind() == "param"
                && param
                    .parent()
                    .and_then(|list| list.parent())
                    .is_some_and(|n| matches!(n.kind(), "method_def" | "macro_def"))
                && param.child_by_field_name("extern_name").is_none()
                && let Some(new) = name
            {
                // Keep Crystal's external named-argument label stable.
                replacement = Some(format!("{} {new}", symbol.name));
            }
        } else {
            let declaration = self
                .index(path)
                .and_then(|i| {
                    i.declarations
                        .iter()
                        .find(|d| d.name == symbol.name && d.selection.json() == target["range"])
                })
                .ok_or(AMBIGUOUS)?;
            is_constant = constant(declaration);
            if declaration.generated
                || (!is_constant && declaration.kind != 6)
                || declaration.kind == 22
            {
                return Err("Cannot rename a generated or special declaration");
            }
            // A single edit must never split a type reopening or an overload set.
            for (_, other) in analysis.declarations() {
                if std::ptr::eq(declaration, other) {
                    continue;
                }
                if constant(other) != is_constant
                    || (!is_constant && other.class_method != declaration.class_method)
                {
                    continue;
                }
                if other.owner == declaration.owner && other.name == symbol.name {
                    return Err(AMBIGUOUS);
                }
                if name == Some(other.name.as_str())
                    && (is_constant || other.owner == declaration.owner)
                {
                    return Err(CONFLICT);
                }
            }
        }
        let method = !symbol.local && !is_constant;
        if !valid(&symbol.name, is_constant, method) {
            return Err("This symbol cannot be renamed safely");
        }
        let Some(new) = name else {
            return Ok(json!({"range":symbol.range,"placeholder":symbol.name}));
        };
        if new == symbol.name || !valid(new, is_constant, method) {
            return Err("Expected a different, valid Crystal name of the same kind");
        }
        let mut edits: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
        let hits = self.search(&symbol, true, Some(new))?;
        for hit in &hits {
            let uri = hit["uri"].as_str().ok_or(AMBIGUOUS)?;
            if !self.editable(uri) {
                return Err("A reference is outside the editable workspace");
            }
            let text = if hit == target {
                replacement.as_deref().unwrap_or(new)
            } else {
                new
            };
            edits
                .entry(uri)
                .or_default()
                .push(json!({"range":hit["range"], "newText":text}));
        }
        let changes: Vec<_> = edits
            .into_iter()
            .map(|(uri, edits)| {
                let version = self.open.get(uri).map(|f| f.doc.version);
                json!({"textDocument":{"uri":uri, "version":version},"edits":edits})
            })
            .collect();
        Ok(json!({"documentChanges":changes}))
    }
}

impl Analysis<'_> {
    pub(super) fn check_use(
        &self,
        selected: &Symbol,
        found: &Symbol,
        byte: usize,
        new: &str,
    ) -> Checked<()> {
        if found.targets.is_empty() && !selected.local {
            return Err(INCOMPLETE);
        }
        if !found.targets.iter().any(|t| selected.targets.contains(t)) {
            return Ok(());
        }
        if found.targets != selected.targets || self.hosts.len() > 1 {
            return Err(AMBIGUOUS);
        }
        if self.doc.tree.root_node().has_error() || !self.doc.recovered_dots.is_empty() {
            return Err(INCOMPLETE);
        }
        let node = self.token(byte).ok_or(INCOMPLETE)?;
        if selected.local {
            let scope = ancestors(node)
                .find(|n| matches!(n.kind(), "method_def" | "macro_def"))
                .unwrap_or(self.doc.tree.root_node());
            for (at, _) in self.doc.source(scope).match_indices(new) {
                if let Some(id) = self.token(scope.start_byte() + at)
                    && id.kind() == "identifier"
                    && self.doc.source(id) == new
                    && !in_text(id)
                    && !named_key(id)
                    && !id.parent().is_some_and(|p| {
                        p.child_by_field_name("receiver").is_some()
                            && p.child_by_field_name("method") == Some(id)
                    })
                {
                    return Err(CONFLICT);
                }
            }
        } else if node.kind() == "identifier" {
            let call = node
                .parent()
                .filter(|p| p.child_by_field_name("method") == Some(node))
                .unwrap_or(node);
            if let Some((recv, _, external)) = self.dispatch(call, 0) {
                if unions::members(&recv.name).contains(&"?") {
                    return Err(INCOMPLETE);
                }
                if !self.lookup(&recv, new, external).is_empty() {
                    return Err(CONFLICT);
                }
            }
            if call.child_by_field_name("receiver").is_none() && self.binding(node, new).is_some() {
                return Err(CONFLICT);
            }
        }
        Ok(())
    }
}
