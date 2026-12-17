//! Resolve occurrences against the same declarations as F12. Only workspace
//! sources containing the spelling need a tree, and only one tree at a time.
mod rename;
use super::{Analysis, Node, ancestors, conditions, in_text, is_scope, named_key};
use crate::{document::Document, server::Server, syntax::word};
use serde_json::{Value, json};
use std::collections::BTreeSet;

// Share answers only for the same spelling, binding and exact target set.
// A repeated request at the same position skips resolution altogether.
// Rename always rechecks the program without consulting this cache.
pub(crate) struct CachedReferences {
    uri: String,
    byte: usize,
    include: bool,
    key: Vec<u8>,
    data: Vec<u8>,
}

impl CachedReferences {
    fn size(&self) -> usize {
        self.uri.len() + self.key.len() + self.data.len()
    }
}

type MethodList<'a> = Vec<(&'a str, &'a super::Declaration)>;

// F12 selects the whole declared path. References and edits identify
// its final segment, matching the range used at each call site.
fn selection(d: &super::Declaration) -> Value {
    let mut range = d.selection.json();
    if !d.generated
        && super::constant(d)
        && let Some((_, leaf)) = d.name.rsplit_once("::")
        && let Some(start) = range["end"]["character"]
            .as_u64()
            .and_then(|end| end.checked_sub(leaf.encode_utf16().count() as u64))
    {
        range["start"] = json!({"line":range["end"]["line"], "character":start});
    }
    range
}

fn offsets<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(name).filter_map(|(byte, name)| {
        (!name.starts_with(word)
            || (!text[..byte].ends_with(word) && !text[byte + name.len()..].starts_with(word)))
        .then_some(byte)
    })
}

struct Symbol {
    name: String,
    range: Value,
    targets: Vec<Value>,
    local: bool,
}

impl<'a> Analysis<'a> {
    // F12 jumps to the most recent assignment. Find references groups
    // reassignments with the original variable, respecting block parameters.
    pub(super) fn first_binding(&self, id: Node<'a>) -> Node<'a> {
        let binder = |n: Node| {
            n.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "param"
                        | "block_body_param"
                        | "splat_param"
                        | "double_splat_param"
                        | "block_param"
                        | "macro_for"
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

    // Ordinary calls have no local binding. Reject disjoint receiver
    // methods before typing their arguments. Only sibling calls without an
    // explicit receiver can reuse the same lexical method lookup.
    fn direct_reference<'b>(
        &'b self,
        symbol: &Symbol,
        byte: usize,
        siblings: &mut Option<(usize, MethodList<'b>)>,
    ) -> Option<bool> {
        let id = self.token(byte)?;
        let call = id.parent()?;
        if call.kind() != "call"
            || call.child_by_field_name("method") != Some(id)
            || id.start_byte() != byte
            || self.doc.source(id) != symbol.name
            || self.doc.macro_context(id)
        {
            return None;
        }
        let methods;
        let targets = if call.child_by_field_name("receiver").is_none()
            && call.start_byte() == byte
            && let Some(body) = call.parent()
        {
            if siblings.as_ref().is_none_or(|(last, _)| *last != body.id()) {
                *siblings = Some((body.id(), self.targets(id, byte)));
            }
            &siblings.as_ref().unwrap().1
        } else {
            methods = self.targets(id, byte);
            &methods
        };
        let relevant = |(uri, d): &(&str, &super::Declaration)| {
            symbol
                .targets
                .iter()
                .any(|t| t["uri"] == *uri && t["range"] == d.selection.json())
        };
        if !targets.iter().any(relevant) {
            return Some(false);
        }
        if targets.len() == 1 {
            return Some(true);
        }
        // A pooled list of candidates loses the receiver of each overload.
        // Revisit the call only if distinct owners could be union members.
        let selected = if call.child_by_field_name("receiver").is_some()
            && targets
                .iter()
                .any(|(_, d)| d.owner() != targets[0].1.owner())
        {
            self.resolved_targets(id, byte, false)
        } else {
            self.narrow_overloads(id, targets.clone(), 0)
        };
        Some(selected.iter().any(relevant))
    }

    // Resolve indexed class calls in the caller's current project. A
    // constant holding a runtime value still needs normal expression inference.
    fn class_candidate(&self, symbol: &Symbol, scope: &str, receiver: &str) -> bool {
        let name = self.resolve_in(scope, receiver);
        if self.contributing(&name).any(|(_, index)| {
            index
                .constants
                .get(&name)
                .is_some_and(|ids| ids.iter().any(|&i| !index.declarations[i].is_type()))
        }) {
            return true;
        }
        let recv = super::Receiver { name, class: true };
        self.lookup(&recv, &symbol.name, true)
            .iter()
            .any(|(uri, d)| {
                symbol
                    .targets
                    .iter()
                    .any(|t| t["uri"] == *uri && t["range"] == d.selection.json())
            })
    }

    fn symbol(&self, byte: usize, workspace: &Server, expected: Option<&str>) -> Option<Symbol> {
        if expected.is_none()
            && self.uri == workspace.macro_api.uri
            && let Some(d) = workspace.macro_api.method_at(self.doc, byte)
        {
            let range = d.selection.json();
            return Some(Symbol {
                name: d.name.clone(),
                targets: vec![json!({"uri":self.uri,"range":range})],
                range,
                local: false,
            });
        }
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
            && workspace
                .index(self.uri)?
                .declarations
                .iter()
                .any(|d| d.name.rsplit("::").next() == Some(name) && selection(d) == range);
        let mut local = false;
        let targets = if declared {
            vec![json!({"uri":self.uri,"range":range})]
        } else if let Some(id) = self.local(node) {
            local = true;
            vec![json!({"uri":self.uri,"range":self.doc.range(self.first_binding(id))})]
        } else {
            let resolve = |a: &Self| {
                if a.captured(node) {
                    Value::Array(a.capture_locations(name, true))
                } else if node.kind() == "constant" {
                    Value::Array(
                        a.navigation_targets(node, byte)
                            .into_iter()
                            .map(|(uri, d)| json!({"uri":uri, "range":selection(d)}))
                            .collect(),
                    )
                } else {
                    a.definition(byte, |path| workspace.imports(a.uri, path))
                }
            };
            let result = if self.hosts.len() > 1 {
                let mut analysis = self.nested(self.uri, self.doc);
                analysis.macro_api = self.macro_api;
                analysis.hosts.clone_from(&self.hosts);
                analysis.per_renderer(true, resolve)
            } else {
                resolve(self)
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
        query: &Document,
        include_declaration: bool,
        new_name: Option<&str>,
    ) -> rename::Checked<Vec<Value>> {
        if symbol.targets.is_empty() {
            return Ok(Vec::new());
        }
        // The macro SDK is available in every program, outside the runtime
        // require graph. Its members need macro lookup even on constants.
        let sdk = !symbol.local
            && symbol
                .targets
                .iter()
                .any(|t| t["uri"] == self.macro_api.uri);
        let mut jobs = Vec::new();
        let mut files: BTreeSet<_> = self.open.keys().map(String::as_str).collect();
        if new_name.is_none()
            && let Some(paths) = self.spellings.files(&symbol.name)
        {
            files.extend(paths);
        } else {
            files.extend(self.sources.keys().map(String::as_str));
        }
        for uri in files {
            if symbol.local && symbol.targets[0]["uri"] != uri && !self.is_template(uri) {
                continue;
            }
            let Some(text) = self.source(uri) else {
                continue;
            };
            if sdk && !text.contains("{{") && !text.contains("{%") {
                continue;
            }
            // Renaming a method can flip a responds_to? test on either spelling.
            let predicate = new_name.filter(|_| !symbol.local && text.contains("responds_to?"));
            // Rename also inspects opaque macro bodies and predicates.
            // Open buffers already have a tree and can differ from disk.
            // Raw macro content has no identifier nodes in the disk index.
            let guarded = self
                .sources
                .get(uri)
                .is_some_and(|s| s.needs_view(self.target(uri), sdk));
            let candidates = if new_name.is_none() && !self.open.contains_key(uri) && !guarded {
                self.sources[uri].candidates(&symbol.name)
            } else {
                offsets(text, &symbol.name).collect()
            };
            if candidates.is_empty() && !predicate.is_some_and(|new| text.contains(new)) {
                continue;
            }
            jobs.push((uri, text, predicate, candidates, guarded));
        }

        // Each worker has a parser and import traversal. All read the same
        // immutable overlay snapshot. Keep small queries, rename and WASM serial.
        let owners = std::sync::OnceLock::new();
        let threads = if !cfg!(target_family = "wasm") && new_name.is_none() && jobs.len() >= 24 {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get().saturating_sub(1).clamp(1, 4))
        } else {
            1
        };
        // Start expensive files first. Workers claim another candidate as
        // soon as they finish one. A single large file can dominate a batch.
        if threads > 1 {
            jobs.sort_unstable_by_key(|(_, text, _, offsets, _)| {
                std::cmp::Reverse(text.len() + offsets.len() * 1024)
            });
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let run = || -> rename::Checked<Vec<Value>> {
            let mut parser = crate::parser();
            let mut graphs = crate::world::SearchGraphs::default();
            let mut hits = Vec::new();
            while let Some(&(uri, text, predicate, ref offsets, guarded)) =
                jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
            {
                let mut candidates = offsets.clone();
                let context = self.reachable_in(uri, &mut graphs);
                let nested = self.is_template(uri)
                    && symbol.targets.iter().any(|t| {
                        t["uri"]
                            .as_str()
                            .is_some_and(|target| self.is_template(target))
                    });
                if !sdk
                    && !nested
                    && !context
                        .iter()
                        .any(|(path, _)| symbol.targets.iter().any(|t| t["uri"] == *path))
                {
                    continue;
                }
                if !sdk
                    && !guarded
                    && new_name.is_none()
                    && !symbol.local
                    && !self.open.contains_key(uri)
                {
                    let source = &self.sources[uri];
                    if candidates.iter().any(|&b| source.class_call(b).is_some()) {
                        // No source nodes are read here. Scope and spelling come
                        // from the disk index and targets from current imports.
                        let mut env = self.analysis_in(uri, query, context.clone(), false);
                        if env.names.program.is_none() {
                            env.use_owners(
                                owners.get_or_init(|| super::owners::Owners::collect(self)),
                            );
                        }
                        let mut possible = std::collections::HashMap::new();
                        candidates.retain(|&b| {
                            let Some((scope, recv)) = source.class_call(b) else {
                                return true;
                            };
                            *possible
                                .entry((scope, recv))
                                .or_insert_with(|| env.class_candidate(symbol, scope, recv))
                        });
                        if candidates.is_empty() {
                            continue;
                        }
                    }
                }
                let scan = |doc: &Document,
                            candidates: &[usize],
                            hits: &mut Vec<Value>|
                 -> rename::Checked<bool> {
                    let mut analysis =
                        self.analysis_in(uri, doc, context.clone(), new_name.is_some());
                    if analysis.names.program.is_none()
                        && !symbol.local
                        && analysis.files.len() > 32
                    {
                        analysis.use_owners(
                            owners.get_or_init(|| super::owners::Owners::collect(self)),
                        );
                    }
                    if let Some(new) = predicate {
                        analysis.check_predicates(&symbol.name, new)?;
                    }
                    let mut siblings = None;
                    for &byte in candidates {
                        if sdk && !analysis.token(byte).is_some_and(|id| doc.macro_context(id)) {
                            continue;
                        }
                        if new_name.is_none()
                            && !symbol.local
                            && analysis.hosts.is_empty()
                            && let Some(matched) =
                                analysis.direct_reference(symbol, byte, &mut siblings)
                        {
                            if matched {
                                let range = doc.edit_range(byte, byte + symbol.name.len());
                                let hit = json!({"uri":uri, "range":range});
                                if !symbol.targets.contains(&hit) {
                                    hits.push(hit);
                                }
                            }
                            continue;
                        }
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
                    // A local result may need a skipped definition.
                    Ok(!analysis.missing_body.get())
                };
                let full;
                let selected;
                let (raw, view) = if let Some(file) = self.open.get(uri) {
                    let view = if new_name.is_none() {
                        file.view(self.target(uri))
                    } else {
                        None
                    };
                    (&file.doc, view)
                } else {
                    if new_name.is_none()
                        && !guarded
                        && let Some(doc) = self.sources[uri].project(&mut parser, &candidates)
                    {
                        let start = hits.len();
                        if scan(&doc, &candidates, &mut hits)? {
                            continue;
                        }
                        hits.truncate(start);
                    }
                    full = if new_name.is_none() && !guarded {
                        self.sources[uri].document(&mut parser)
                    } else if self.is_template(uri) {
                        Document::new_ecr(&mut parser, text.to_owned(), 0)
                    } else {
                        Document::new(&mut parser, text.to_owned(), 0)
                    };
                    selected = if new_name.is_none() && guarded {
                        self.target(uri).view(&full)
                    } else {
                        None
                    };
                    (&full, selected.as_ref())
                };
                if sdk && let Some(view) = view {
                    // A live guard expression is only present in the raw tree.
                    for byte in &candidates {
                        if let Some(doc) = view.document_at(raw, *byte) {
                            scan(doc, std::slice::from_ref(byte), &mut hits)?;
                        }
                    }
                } else {
                    scan(view.map_or(raw, |v| &v.doc), &candidates, &mut hits)?;
                }
            }
            Ok(hits)
        };
        let mut hits = if threads == 1 {
            run()?
        } else {
            std::thread::scope(|scope| -> rename::Checked<Vec<Value>> {
                let mut work = Vec::new();
                for _ in 1..threads {
                    if let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope, run) {
                        work.push(worker);
                    }
                }
                let mut hits = run()?;
                for worker in work {
                    hits.extend(worker.join().unwrap()?);
                }
                // Every file belongs to only one worker, so a stable sort
                // restores the original URI and source order.
                hits.sort_by(|a, b| a["uri"].as_str().cmp(&b["uri"].as_str()));
                Ok(hits)
            })?
        };
        if include_declaration {
            for target in &symbol.targets {
                if !hits.contains(target) {
                    hits.push(target.clone());
                }
            }
        }
        Ok(hits)
    }

    // Cursor movement must not start a workspace search. Resolve only matching
    // tokens in this buffer against the same bindings as find references.
    pub(crate) fn highlights(&self, uri: &str, byte: usize) -> Value {
        let file = &self.open[uri];
        let view = file.view(self.target(uri));
        let Some(doc) = view.map_or(Some(&file.doc), |v| v.document_at(&file.doc, byte)) else {
            return json!([]);
        };
        let analysis = self.analysis(uri, doc);
        let Some(symbol) = analysis.symbol(byte, self, None) else {
            return json!([]);
        };
        if symbol.targets.is_empty() {
            return json!([]);
        }
        let mut result = Vec::new();
        for at in offsets(&doc.text, &symbol.name) {
            let Some(hit) = analysis.symbol(at, self, Some(&symbol.name)) else {
                continue;
            };
            if !hit.targets.iter().any(|t| symbol.targets.contains(t)) {
                continue;
            }
            let write = hit
                .targets
                .iter()
                .any(|t| t["uri"] == uri && t["range"] == hit.range)
                || analysis.token(at).is_some_and(|id| {
                    id.parent().is_some_and(|p| {
                        p.kind() == "assign"
                            && p.children_by_field_name("lhs", &mut p.walk())
                                .any(|lhs| lhs == id)
                    })
                });
            result.push(json!({"range":hit.range, "kind":if write { 3 } else { 2 }}));
        }
        Value::Array(result)
    }

    pub(crate) fn references(&mut self, uri: &str, byte: usize, include: bool) -> Value {
        if let Some(hit) = self
            .references
            .iter()
            .find(|r| r.uri == uri && r.byte == byte && r.include == include)
            && let Ok(value) = serde_json::from_slice(&hit.data)
        {
            return value;
        }
        let file = &self.open[uri];
        let doc = match file.view(self.target(uri)) {
            Some(view) => match view.document_at(&file.doc, byte) {
                Some(doc) => doc,
                None => return json!([]),
            },
            None => &file.doc,
        };
        let analysis = self.analysis(uri, doc);
        let Some(symbol) = analysis.symbol(byte, self, None) else {
            return json!([]);
        };
        if symbol.targets.is_empty() {
            return json!([]);
        }
        let key = serde_json::to_vec(&(&symbol.name, symbol.local, &symbol.targets)).unwrap();
        if let Some(hit) = self
            .references
            .iter()
            .find(|r| r.include == include && r.key == key)
            && let Ok(value) = serde_json::from_slice(&hit.data)
        {
            return value;
        }
        let result = Value::Array(
            self.search(&symbol, analysis.doc, include, None)
                .unwrap_or_default(),
        );
        // Charge the whole cache, so a large list can use free space while
        // preserving the original 2 MiB ceiling.
        const LIMIT: usize = 2 * 1024 * 1024;
        if let Ok(data) = serde_json::to_vec(&result)
            && data.len() + key.len() + uri.len() <= LIMIT
        {
            let entry = CachedReferences {
                uri: uri.to_owned(),
                byte,
                include,
                key,
                data,
            };
            let mut used = self
                .references
                .iter()
                .map(CachedReferences::size)
                .sum::<usize>()
                + entry.size();
            while self.references.len() >= 32 || used > LIMIT {
                used -= self.references.pop_front().unwrap().size();
            }
            self.references.push_back(entry);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_large_reference_lists_only_for_the_same_binding_and_mode() {
        let mut server = Server::default();
        let text = format!(
            "def act(n : Int32); end\ndef act(n : String); end\nact(1)\nact(2)\nact(\"s\")\n{}",
            "act(3)\n".repeat(16)
        );
        // Use long paths to exceed 64 KiB without a large syntax tree.
        let uri = format!("file:///app/{}main.cr", "x".repeat(4096));
        server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
        let at = |needle: &str| text.find(needle).unwrap();
        let first = server.references(&uri, at("act(1)"), false);
        assert_eq!(first.as_array().unwrap().len(), 18);
        assert_eq!(server.references(&uri, at("act(2)"), false), first);
        assert_eq!(server.references.len(), 1);
        assert!(server.references[0].data.len() > 64 * 1024);
        assert_eq!(
            server
                .references(&uri, at("act(\""), false)
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            server
                .references(&uri, at("act(2)"), true)
                .as_array()
                .unwrap()
                .len(),
            19
        );
        assert_eq!(server.references.len(), 3);
        server.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":"act(1)"}]}}));
        assert!(server.references.is_empty());
    }
}
