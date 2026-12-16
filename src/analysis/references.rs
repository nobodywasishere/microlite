//! Resolve occurrences against the same declarations as F12. Only workspace
//! sources containing the spelling need a tree, and only one tree at a time.
mod rename;
use super::{Analysis, Node, ancestors, conditions, in_text, is_scope, named_key};
use crate::{document::Document, server::Server};
use serde_json::{Value, json};
use std::collections::BTreeSet;

struct Symbol {
    name: String,
    range: Value,
    targets: Vec<Value>,
    local: bool,
}

impl<'a> Analysis<'a> {
    // F12 jumps to the most recent assignment. Find references groups
    // reassignments with the original variable, respecting block parameters.
    fn first_binding(&self, id: Node<'a>) -> Node<'a> {
        let binder = |n: Node| {
            n.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "param"
                        | "block_body_param"
                        | "splat_param"
                        | "double_splat_param"
                        | "block_param"
                        | "rescue"
                )
            })
        };
        if binder(id) {
            return id;
        }
        let mut first = id;
        for n in self.bindings(id, id.start_byte()) {
            if self.doc.source(n) == self.doc.source(id) {
                first = n;
                if binder(n) {
                    break;
                }
            }
        }
        // If the variable was introduced in alternatives, normalize each
        // assignment (and reads after the join) to the same source location.
        for outer in ancestors(first).take_while(|n| !is_scope(n.kind())) {
            let mut writes = Vec::new();
            conditions::branch_bindings(self.doc, outer, &mut writes);
            if writes.contains(&first)
                && let Some(earliest) = writes
                    .into_iter()
                    .filter(|n| self.doc.source(*n) == self.doc.source(first))
                    .min_by_key(Node::start_byte)
            {
                first = earliest;
            }
        }
        first
    }

    fn symbol(&self, byte: usize, workspace: &Server, expected: Option<&str>) -> Option<Symbol> {
        let node = self.token(byte)?;
        if !matches!(
            node.kind(),
            "identifier" | "instance_var" | "constant" | "operator" | "class_var"
        ) || node.is_missing()
            || named_key(node)
            || in_text(node)
            || !self.doc.in_code(byte)
        {
            return None;
        }
        let path = if node.kind() == "constant" {
            self.path_at(node, byte)
        } else {
            self.doc.source(node)
        };
        // Tree-sitter includes the leading dot in the first method of &.foo.
        let name = path
            .rsplit("::")
            .next()?
            .trim_start_matches('.')
            .trim_start();
        let end = node.start_byte() + path.len();
        let start = end - name.len();
        if name.is_empty() || expected.is_some_and(|n| n != name || byte != start) {
            return None;
        }
        let range = if node.byte_range() == (start..end) {
            self.doc.range(node)
        } else {
            self.doc.edit_range(start, end)
        };
        // A method declaration identifies exactly this overload. Looking
        // it up as a call would make all overloads appear interchangeable.
        let declared = end == node.end_byte()
            && workspace.index(self.uri)?.declarations.iter().any(|d| {
                d.name.rsplit("::").next() == Some(name)
                    && d.selection.json() == self.doc.range(node)
            });
        let mut local = false;
        let targets = if declared {
            vec![json!({"uri":self.uri,"range":self.doc.range(node)})]
        } else if let Some(id) = self.local(node) {
            local = true;
            vec![json!({"uri":self.uri,"range":self.doc.range(self.first_binding(id))})]
        } else {
            let result = if self.hosts.len() > 1 {
                Analysis::new(self.uri, self.doc, self.files.clone())
                    .per_renderer(true, |a| a.definition(byte, workspace))
            } else {
                self.definition(byte, workspace)
            };
            let Value::Array(targets) = result else {
                return None;
            };
            targets
        };
        Some(Symbol {
            name: name.to_owned(),
            range,
            targets,
            local,
        })
    }
}

impl Server {
    fn source(&self, uri: &str) -> Option<&str> {
        self.open
            .get(uri)
            .map(|f| f.doc.text.as_str())
            .or_else(|| self.sources.get(uri).map(|s| s.text.as_str()))
    }

    fn search(
        &self,
        symbol: &Symbol,
        include_declaration: bool,
        new_name: Option<&str>,
    ) -> rename::Checked<Vec<Value>> {
        let mut hits = Vec::new();
        let mut graphs = crate::server::SearchGraphs::default();
        if symbol.targets.is_empty() {
            return Ok(hits);
        }
        let owners = std::cell::OnceCell::new();
        let mut parser = crate::parser();
        let files: BTreeSet<_> = self.sources.keys().chain(self.open.keys()).collect();
        for uri in files {
            if symbol.local && symbol.targets[0]["uri"] != *uri && !uri.ends_with(".ecr") {
                continue;
            }
            let Some(text) = self.source(uri) else {
                continue;
            };
            // Renaming a method can flip a responds_to? test on either spelling.
            let predicate = new_name.filter(|_| !symbol.local && text.contains("responds_to?"));
            // Rename also inspects opaque macro bodies and predicates.
            // Open buffers already have a tree and can differ from disk.
            let candidates = if new_name.is_none() && !self.open.contains_key(uri) {
                self.sources[uri].candidates(&symbol.name)
            } else {
                let word = |c: char| c == '_' || c.is_alphanumeric() || c >= '\u{a0}';
                text.match_indices(&symbol.name)
                    .filter_map(|(byte, name)| {
                        (!name.starts_with(word)
                            || (!text[..byte].ends_with(word)
                                && !text[byte + name.len()..].starts_with(word)))
                        .then_some(byte)
                    })
                    .collect()
            };
            if candidates.is_empty() && !predicate.is_some_and(|new| text.contains(new)) {
                continue;
            }
            let context = self.reachable_in(uri, &mut graphs);
            if !context
                .iter()
                .any(|(path, _)| symbol.targets.iter().any(|t| t["uri"] == *path))
            {
                continue;
            }
            let scan = |doc: &Document, hits: &mut Vec<Value>| -> rename::Checked<bool> {
                let mut analysis = Analysis::new(uri, doc, context.clone());
                if !symbol.local && analysis.files.len() > 32 {
                    analysis
                        .use_owners(owners.get_or_init(|| super::owners::Owners::collect(self)));
                }
                if let Some(new) = predicate {
                    analysis.check_predicates(&symbol.name, new)?;
                }
                for &byte in &candidates {
                    let Some(found) = analysis.symbol(byte, self, Some(&symbol.name)) else {
                        if new_name.is_some()
                            && !symbol.local
                            && analysis
                                .token(byte)
                                .is_some_and(|n| n.kind() == "macro_content")
                        {
                            return Err("A macro body may refer to this name");
                        }
                        continue;
                    };
                    if let Some(new) = new_name {
                        analysis.check_use(symbol, &found, byte, new)?;
                    }
                    if !found.targets.iter().any(|t| symbol.targets.contains(t)) {
                        continue;
                    }
                    let hit = json!({"uri":uri, "range":found.range});
                    if !symbol.targets.contains(&hit) {
                        hits.push(hit);
                    }
                }
                // Untyped parameter inference reads calls throughout the
                // file. A local result may also need a skipped definition.
                Ok(analysis.hint_calls.get().is_none() && !analysis.missing_body.get())
            };
            if let Some(file) = self.open.get(uri) {
                scan(&file.doc, &mut hits)?;
                continue;
            }
            if new_name.is_none()
                && let Some(doc) = self.sources[uri].project(&mut parser, &candidates)
            {
                let start = hits.len();
                if scan(&doc, &mut hits)? {
                    continue;
                }
                hits.truncate(start);
            }
            let full = if uri.ends_with(".ecr") {
                Document::new_ecr(&mut parser, text.to_owned(), 0)
            } else {
                Document::new(&mut parser, text.to_owned(), 0)
            };
            scan(&full, &mut hits)?;
        }
        if include_declaration {
            for target in &symbol.targets {
                if !hits.contains(target) {
                    hits.push(target.clone());
                }
            }
        }
        Ok(hits)
    }

    pub(crate) fn references(
        &self,
        uri: &str,
        doc: &Document,
        byte: usize,
        include: bool,
    ) -> Value {
        let analysis = Analysis::new(uri, doc, self.reachable(uri));
        let Some(symbol) = analysis.symbol(byte, self, None) else {
            return json!([]);
        };
        Value::Array(self.search(&symbol, include, None).unwrap_or_default())
    }
}
