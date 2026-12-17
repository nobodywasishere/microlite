//! Resolve occurrences against the same declarations as F12.
mod rename;
use super::{Analysis, Node, ancestors, conditions, in_text, is_scope, named_key};
use crate::{index::Index, syntax::word};
pub(crate) use rename::{AMBIGUOUS, Checked, valid};
use serde_json::{Value, json};

type MethodList<'a> = Vec<(&'a str, &'a super::Declaration)>;

// F12 selects the whole declared path. References and edits identify
// its final segment, matching the range used at each call site.
pub(crate) fn selection(d: &super::Declaration) -> Value {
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

pub(crate) fn offsets<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(name).filter_map(|(byte, name)| {
        (!name.starts_with(word)
            || (!text[..byte].ends_with(word) && !text[byte + name.len()..].starts_with(word)))
        .then_some(byte)
    })
}

pub(crate) struct Symbol {
    pub name: String,
    pub range: Value,
    pub targets: Vec<Value>,
    pub local: bool,
}

// Bound to a single candidate file. Its own current index may be outside
// the narrowed import graph, for example when looking up an SDK symbol.
pub(crate) struct ReferenceFile<'a> {
    pub index: Option<&'a Index>,
    pub imports: &'a dyn Fn(&str) -> Vec<String>,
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
    pub(crate) fn class_candidate(&self, symbol: &Symbol, scope: &str, receiver: &str) -> bool {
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

    pub(crate) fn symbol(
        &self,
        byte: usize,
        file: &ReferenceFile,
        expected: Option<&str>,
    ) -> Option<Symbol> {
        if expected.is_none()
            && let Some(api) = self.macro_api
            && self.uri == api.uri
            && let Some(d) = api.method_at(self.doc, byte)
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
            && file
                .index?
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
                    a.definition(byte, file.imports)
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

    pub(crate) fn scan_references(
        &self,
        file: &ReferenceFile,
        symbol: &Symbol,
        candidates: &[usize],
        sdk: bool,
        new_name: Option<&str>,
        hits: &mut Vec<Value>,
    ) -> Checked<bool> {
        let mut siblings = None;
        for &byte in candidates {
            if sdk
                && !self
                    .token(byte)
                    .is_some_and(|id| self.doc.macro_context(id))
            {
                continue;
            }
            if new_name.is_none()
                && !symbol.local
                && self.hosts.is_empty()
                && let Some(matched) = self.direct_reference(symbol, byte, &mut siblings)
            {
                if matched {
                    let range = self.doc.edit_range(byte, byte + symbol.name.len());
                    let hit = json!({"uri":self.uri, "range":range});
                    if !symbol.targets.contains(&hit) {
                        hits.push(hit);
                    }
                }
                continue;
            }
            let Some(found) = self.symbol(byte, file, Some(&symbol.name)) else {
                if new_name.is_some()
                    && !symbol.local
                    && self
                        .token(byte)
                        .is_some_and(|n| n.kind() == "macro_content")
                {
                    return Err("A macro body may refer to this name");
                }
                continue;
            };
            if let Some(new) = new_name {
                self.check_use(symbol, &found, byte, new)?;
            }
            if !found.targets.iter().any(|t| symbol.targets.contains(t)) {
                continue;
            }
            let hit = json!({"uri":self.uri, "range":found.range});
            if !symbol.targets.contains(&hit) {
                hits.push(hit);
            }
        }
        // A local result may need a skipped definition.
        Ok(!self.missing_body.get())
    }

    pub(crate) fn reference_highlights(&self, byte: usize, file: &ReferenceFile) -> Value {
        let Some(symbol) = self.symbol(byte, file, None) else {
            return json!([]);
        };
        if symbol.targets.is_empty() {
            return json!([]);
        }
        let mut result = Vec::new();
        for at in offsets(&self.doc.text, &symbol.name) {
            let Some(hit) = self.symbol(at, file, Some(&symbol.name)) else {
                continue;
            };
            if !hit.targets.iter().any(|t| symbol.targets.contains(t)) {
                continue;
            }
            let write = hit
                .targets
                .iter()
                .any(|t| t["uri"] == self.uri && t["range"] == hit.range)
                || self.token(at).is_some_and(|id| {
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
}
