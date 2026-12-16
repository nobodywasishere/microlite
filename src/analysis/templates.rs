//! A literal render call provides lexical context for a template. Keep only
//! names, source locations and type evidence, never a second copy of its tree.
use super::{Analysis, Receiver, ancestors, in_text, named_key};
use crate::{document::Document, index::Index};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use tree_sitter::Node;

pub(crate) struct Site {
    path: String,
    pub(super) owner: Receiver,
    pub(super) locals: BTreeMap<String, Capture>,
}

pub(super) struct Capture {
    pub types: Vec<String>,
    pub range: Value,
}

impl<'a> Analysis<'a> {
    pub fn new(uri: &'a str, doc: &'a Document, files: Vec<(String, &'a Index)>) -> Self {
        let mut hosts = vec![];
        if uri.ends_with(".ecr") {
            let path = percent_decode_str(uri).decode_utf8_lossy();
            for (source, index) in &files {
                for site in &index.templates {
                    if path.ends_with(&site.path) {
                        hosts.push((source.clone(), site));
                    }
                }
            }
            // A more specific literal path wins over a matching basename.
            let best = hosts.iter().map(|(_, s)| s.path.len()).max().unwrap_or(0);
            hosts.retain(|(_, s)| s.path.len() == best);
        }
        Self {
            aliases: Default::default(),
            hint_calls: Default::default(),
            typed_fields: Default::default(),
            hint_depth: Default::default(),
            hint_types: Default::default(),
            uri,
            doc,
            files,
            hosts,
        }
    }

    pub(crate) fn render_sites(doc: &Document, index: &Index) -> Vec<Site> {
        let mut sites = vec![];
        if !doc.text.contains(".ecr\"") {
            return sites;
        }
        let local = Analysis::new("", doc, vec![(String::new(), index)]);
        let root = doc.tree.root_node();
        let mut cache = BTreeMap::new();
        for (at, _) in doc.text.match_indices(".ecr\"") {
            let Some(string) = root
                .named_descendant_for_byte_range(at, at + 4)
                .and_then(|leaf| ancestors(leaf).find(|n| n.kind() == "string"))
            else {
                continue;
            };
            let Some(call) = string
                .parent()
                .filter(|args| {
                    args.kind() == "argument_list" && args.named_child(0) == Some(string)
                })
                .and_then(|args| args.parent())
            else {
                continue;
            };
            let Some(method) = call.child_by_field_name("method") else {
                continue;
            };
            if !matches!(
                doc.source(method),
                "render" | "embed" | "def_to_s" | "layout" | "render_html"
            ) {
                continue;
            }
            let path = doc
                .source(string)
                .trim_matches('"')
                .trim_start_matches("./");
            if path.contains("#{") {
                continue;
            }
            let mut locals = BTreeMap::new();
            for id in local.bindings(call, call.start_byte()) {
                let name = doc.source(id);
                if locals.contains_key(name) {
                    continue;
                }
                let types = cache.entry(id.id()).or_insert_with(|| {
                    if let Some(param) = id.parent().filter(|n| n.kind() == "param") {
                        return local
                            .parameter_types(param, &mut 64, &mut vec![])
                            .unwrap_or_default();
                    }
                    local
                        .receiver(id, 0)
                        .filter(|r| !r.class)
                        .map(|r| r.name)
                        .into_iter()
                        .collect()
                });
                locals.insert(
                    name.to_owned(),
                    Capture {
                        types: types.clone(),
                        range: doc.range(id),
                    },
                );
            }
            sites.push(Site {
                path: format!("/{path}"),
                owner: local.implicit(call),
                locals,
            });
        }
        sites
    }

    // The same template may be rendered with a parameter in one class
    // and an implicit getter in another. Keep distinct definitions, but
    // suggest only members available at every known render site.
    pub fn per_renderer(mut self, definitions: bool, query: impl Fn(&Self) -> Value) -> Value {
        if self.hosts.len() < 2 {
            return query(&self);
        }
        let mut result = Vec::new();
        for (i, host) in std::mem::take(&mut self.hosts).into_iter().enumerate() {
            self.hosts.push(host);
            // A literal may contain a captured variable from this renderer.
            self.hint_types.get_mut().clear();
            let Value::Array(items) = query(&self) else {
                return Value::Null;
            };
            self.hosts.clear();
            if definitions {
                for item in items {
                    if !result.contains(&item) {
                        result.push(item)
                    }
                }
            } else if i == 0 {
                result = items;
            } else {
                let labels: std::collections::BTreeSet<_> = items
                    .iter()
                    .filter_map(|item| item["label"].as_str())
                    .collect();
                result.retain(|item| {
                    item["label"]
                        .as_str()
                        .is_some_and(|label| labels.contains(label))
                });
                if result.is_empty() {
                    break;
                }
            }
        }
        Value::Array(result)
    }

    pub(super) fn host_owner(&self) -> Option<&Receiver> {
        let (_, first) = self.hosts.first()?;
        self.hosts
            .iter()
            .all(|(_, s)| s.owner == first.owner)
            .then_some(&first.owner)
    }

    // An explicit method name or a new local in the template shadows captures.
    pub(super) fn captured(&self, node: Node<'a>) -> bool {
        if self.hosts.is_empty()
            || node.kind() != "identifier"
            || named_key(node)
            || in_text(node)
            || node
                .parent()
                .is_some_and(|n| n.child_by_field_name("method") == Some(node))
            || ancestors(node).any(|n| n.kind() == "method_def")
        {
            return false;
        }
        self.hosts
            .iter()
            .all(|(_, s)| s.locals.contains_key(self.doc.source(node)))
    }

    pub(super) fn capture_type(&self, name: &str) -> Option<String> {
        let mut names = vec![];
        for (_, site) in &self.hosts {
            let types = &site.locals.get(name)?.types;
            if types.is_empty() {
                return None;
            }
            names.extend(types.iter().map(|ty| self.resolve_in(&site.owner.name, ty)));
        }
        self.common_type(names)
    }
}
