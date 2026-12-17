//! Index insertion points. Resolve their bindings in the current program only
//! when the template is queried, so edits to a dependency are visible too.
use super::{Analysis, Receiver, ancestors, in_text, named_key};
use crate::analysis::unions::UNKNOWN;
use crate::{
    document::{Document, Span},
    project::Target,
    server::Server,
};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Clone)]
pub(crate) struct Site {
    path: String,
    from_dir: bool,
    at: usize,
}

#[derive(Clone)]
pub(super) struct Host {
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
    uri: String,
    span: Span,
    binding: Span,
}

impl Server {
    // Never retain a second tree for a closed caller. The cached selection
    // is valid only for the target that was active when it was indexed.
    fn with_caller(&self, uri: &str, target: &Target, visit: impl FnOnce(&Document)) {
        if let Some(open) = self.open.get(uri) {
            visit(open.view(target).map_or(&open.doc, |view| &view.doc));
        } else if let Some(source) = self.sources.get(uri) {
            let mut parser = crate::parser();
            if source.needs_view(target, false) {
                let raw =
                    Document::project_guards(&mut parser, &source.text, 0, source.template, &[]);
                visit(target.view(&raw).as_ref().map_or(&raw, |view| &view.doc));
            } else {
                visit(&source.document(&mut parser));
            }
        }
    }
}

impl<'a> Analysis<'a> {
    pub fn new(
        uri: &'a str,
        doc: &'a Document,
        files: crate::server::Scope<'a>,
        target: &'a crate::project::Target,
    ) -> Self {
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
            hosts: vec![],
        }
    }

    pub(crate) fn render_sites(doc: &Document) -> Vec<Site> {
        let mut sites = vec![];
        if !doc.text.contains(".ecr\"") && !doc.text.contains("ECR.") {
            return sites;
        }
        let root = doc.tree.root_node();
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
            sites.push(Site {
                path: if relative.is_some() {
                    path.into()
                } else {
                    format!("/{path}")
                },
                from_dir: relative.is_some(),
                at,
            });
        }
        sites
    }

    pub(crate) fn load_hosts(&mut self, server: &Server) {
        if self.doc.template.is_none() {
            return;
        }
        let path = percent_decode_str(self.uri).decode_utf8_lossy();
        let mut matched = Vec::new();
        for &(source, index) in &self.files {
            if !index.guarded_templates && !index.templates.iter().any(|s| s.matches(source, &path))
            {
                continue;
            }
            server.with_caller(source, self.target, |doc| {
                let active;
                let sites = if index.guarded_templates {
                    active = Self::render_sites(doc);
                    &active
                } else {
                    &index.templates
                };
                let mut caller = Analysis::new(source, doc, self.files.clone(), self.target);
                caller.names.program = self.names.program;
                let root = doc.tree.root_node();
                for site in sites.iter().filter(|s| s.matches(source, &path)) {
                    let Some(call) = root
                        .named_descendant_for_byte_range(site.at, site.at + 1)
                        .and_then(|s| s.parent())
                        .and_then(|args| args.parent())
                        .filter(|c| c.kind() == "call")
                    else {
                        continue;
                    };
                    let instance = call
                        .child_by_field_name("method")
                        .is_some_and(|m| doc.source(m) == "def_to_s");
                    matched.push((site.specificity(), caller.capture(call, instance)));
                }
            });
        }
        let best = matched.iter().map(|(priority, _)| *priority).max();
        self.hosts = matched
            .into_iter()
            .filter(|(p, _)| Some(*p) == best)
            .map(|(_, h)| h)
            .collect();
    }

    fn capture(&self, call: Node<'a>, instance: bool) -> Host {
        let mut owner = self.implicit(call);
        let mut locals = BTreeMap::new();
        if instance {
            owner.class = false;
        } else {
            for id in self.bindings(call, call.start_byte()) {
                let name = self.doc.source(id);
                if locals.contains_key(name) {
                    continue;
                }
                locals.insert(
                    name.to_owned(),
                    Capture {
                        uri: self.uri.into(),
                        span: self.doc.span(id),
                        binding: self.doc.span(self.first_binding(id)),
                        ty: self
                            .binding_type_at(id, call, 0)
                            .filter(|r| !r.class)
                            .map(|r| r.name),
                    },
                );
            }
            for (name, local) in self.macro_locals(call) {
                locals.entry(name.into()).or_insert_with(|| Capture {
                    uri: local.uri.into(),
                    span: *local.span,
                    binding: *local.span,
                    ty: local.ty.filter(|r| !r.class).map(|r| r.name),
                });
            }
        }
        Host { owner, locals }
    }

    pub(super) fn capture_locations(&self, name: &str, references: bool) -> Vec<Value> {
        let mut sites = Vec::new();
        for host in &self.hosts {
            let local = &host.locals[name];
            let span = if references {
                local.binding
            } else {
                local.span
            };
            let location = serde_json::json!({"uri":local.uri,"range":span.json()});
            if !sites.contains(&location) {
                sites.push(location);
            }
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
        let first = self.hosts.first()?;
        self.hosts
            .iter()
            .all(|s| s.owner == first.owner)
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
            .all(|s| s.locals.contains_key(self.doc.source(node)))
    }

    pub(super) fn capture_type(&self, name: &str) -> Option<String> {
        let mut types = super::unions::Results::default();
        for site in &self.hosts {
            let ty = site.locals.get(name)?.ty.as_deref().unwrap_or(UNKNOWN);
            types.add(&self.resolve_in(&site.owner.name, ty), false)?;
        }
        types.name()
    }
}
