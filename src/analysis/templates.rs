//! A literal render call provides lexical context for a template. Keep only
//! names, source locations and type evidence, never a second copy of its tree.
use super::{Analysis, Receiver, ancestors, in_text, named_key};
use crate::analysis::unions::UNKNOWN;
use crate::{document::Document, index::Index};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Clone)]
pub(crate) struct Site {
    path: String,
    from_dir: bool,
    pub(super) owner: Receiver,
    pub(super) locals: BTreeMap<String, Capture>,
}

impl Site {
    // Both paths are decoded for comparison. An explicit __DIR__ pins a
    // particular file, even with multiple views sharing the same basename.
    pub(crate) fn matches(&self, source: &str, path: &str) -> bool {
        if self.from_dir {
            let uri = percent_decode_str(source).decode_utf8_lossy();
            crate::requires::relative(&uri, &self.path).as_deref() == Some(path)
        } else {
            path.ends_with(&self.path)
        }
    }

    fn specificity(&self) -> (bool, usize) {
        (
            self.from_dir,
            if self.from_dir { 0 } else { self.path.len() },
        )
    }
}

#[derive(Clone)]
pub(super) struct Capture {
    pub ty: Option<String>,
    pub range: Value,
}

impl<'a> Analysis<'a> {
    pub fn new(
        uri: &'a str,
        doc: &'a Document,
        files: crate::server::Scope<'a>,
        target: &'a crate::project::Target,
    ) -> Self {
        let mut hosts = vec![];
        if doc.template.is_some() {
            let path = percent_decode_str(uri).decode_utf8_lossy();
            for (source, index) in &files {
                for site in &index.templates {
                    if site.matches(source, &path) {
                        hosts.push(((*source).to_owned(), site));
                    }
                }
            }
            // A more specific literal path wins over a matching basename.
            let best = hosts.iter().map(|(_, s)| s.specificity()).max();
            hosts.retain(|(_, s)| Some(s.specificity()) == best);
        }
        Self {
            target,
            expansion: None,
            macro_api: None,
            macro_types: Default::default(),
            missing_body: Default::default(),
            missing_hooks: Default::default(),
            visible: None,
            names: Default::default(),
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
        if !doc.text.contains(".ecr\"") && !doc.text.contains("ECR.") {
            return sites;
        }
        let local = Analysis::new("", doc, vec![("", index)], &crate::project::DEFAULT_TARGET);
        let root = doc.tree.root_node();
        let mut cache = BTreeMap::new();
        for (at, _) in doc.text.match_indices('"') {
            let Some(string) = root
                .named_descendant_for_byte_range(at, at + 1)
                .filter(|n| n.kind() == "string" && n.start_byte() == at)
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
            let Some(literal) = doc
                .source(string)
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
            else {
                continue;
            };
            // Only explicit ECR calls establish templates with other suffixes.
            let ecr = call
                .child_by_field_name("receiver")
                .is_some_and(|r| doc.source(r).trim_start_matches("::") == "ECR");
            if !ecr && !literal.ends_with(".ecr") {
                continue;
            }
            let relative = literal.strip_prefix("#{__DIR__}/");
            let path = relative.unwrap_or(literal).trim_start_matches("./");
            if path.is_empty() || path.contains("#{") || path.contains('\\') {
                continue;
            }
            let mut owner = local.implicit(call);
            let bindings = if doc.source(method) == "def_to_s" {
                // The macro installs an instance method even when called
                // directly inside a class, struct or record declaration.
                owner.class = false;
                Vec::new()
            } else {
                local.bindings(call, call.start_byte())
            };
            let mut locals = BTreeMap::new();
            for id in bindings {
                let name = doc.source(id);
                if locals.contains_key(name) {
                    continue;
                }
                let ty = cache
                    .entry(id.id())
                    .or_insert_with(|| local.receiver(id, 0).filter(|r| !r.class).map(|r| r.name));
                locals.insert(
                    name.to_owned(),
                    Capture {
                        ty: ty.clone(),
                        range: doc.range(id),
                    },
                );
            }
            sites.push(Site {
                path: if relative.is_some() {
                    path.into()
                } else {
                    format!("/{path}")
                },
                from_dir: relative.is_some(),
                owner,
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
        if let Some(frame) = &self.expansion {
            return Some(&frame.owner);
        }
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
        let mut types = super::unions::Results::default();
        for (_, site) in &self.hosts {
            let ty = site.locals.get(name)?.ty.as_deref().unwrap_or(UNKNOWN);
            types.add(&self.resolve_in(&site.owner.name, ty), false)?;
        }
        types.name()
    }
}
