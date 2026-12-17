//! Index insertion points. Resolve their bindings in the current program only
//! when the template is queried, so edits to a dependency are visible too.
pub(crate) mod origins;
mod trace;
mod yields;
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
    direct: bool,
}

#[derive(Clone)]
pub(crate) struct Host {
    yielded: yields::Yield,
    pub(super) partial: bool,
    pub(super) owner: Receiver,
    pub(super) locals: BTreeMap<String, Capture>,
}

impl Site {
    fn possible_generator(text: &str) -> bool {
        text.contains("{{") && text.contains("run")
    }

    pub(crate) fn possible_text(text: &str) -> bool {
        text.contains(".ecr\"")
            || text.contains("ECR.")
            || text.contains(".cr\"")
            || text.contains("read_file")
            || Self::possible_generator(text)
    }
    pub(crate) fn direct(&self, source: &str, path: &str) -> bool {
        self.direct && self.matches(source, path)
    }
    // Both paths are decoded for comparison. An explicit __DIR__ pins a
    // particular file, even with multiple views sharing the same basename.
    pub(crate) fn matches(&self, source: &str, path: &str) -> bool {
        if self.path.is_empty() {
            return false;
        }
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
            compact_unknowns: true,
            inputs: None,
            method_evidence: None,
            expansion: None,
            macro_api: None,
            macro_types: Default::default(),
            renaming: false,
            missing_body: Default::default(),
            missing_hooks: Default::default(),
            visible: None,
            names: Default::default(),
            aliases: Default::default(),
            hint_calls: Default::default(),
            typed_fields: Default::default(),
            inference: Default::default(),
            exhausted: Default::default(),
            solver_budget: Default::default(),
            uri,
            doc,
            files,
            hosts: vec![],
        }
    }

    pub(crate) fn prepare_request(&mut self, server: &'a Server, renaming: bool) {
        self.inputs = server.inputs_for(self.uri);
        self.macro_api = Some(&server.macro_api);
        self.renaming = renaming;
        self.load_hosts(server);
    }

    // Captures and layout results must use the same inference rules as
    // the request, even when following nested templates or macro wrappers.
    pub(super) fn nested<'b>(&self, uri: &'b str, doc: &'b Document) -> Analysis<'b>
    where
        'a: 'b,
    {
        let mut child = Analysis::new(uri, doc, self.files.clone(), self.target);
        child.inputs = self.inputs;
        child.names.program = self.names.program;
        child.renaming = self.renaming;
        child
    }

    pub(crate) fn render_sites(doc: &Document) -> Vec<Site> {
        let mut sites = vec![];
        if !Site::possible_text(&doc.text) {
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
            let Some(arg) = string
                .parent()
                .and_then(|p| {
                    if p.kind() == "named_expr" {
                        p.parent()
                    } else {
                        Some(p)
                    }
                })
                .filter(|a| a.kind() == "argument_list")
            else {
                continue;
            };
            let Some(call) = arg.parent().filter(|n| n.kind() == "call") else {
                continue;
            };
            let Some(method) = call.child_by_field_name("method") else {
                continue;
            };
            if call
                .child_by_field_name("receiver")
                .is_some_and(|r| r.kind() != "constant")
                || ancestors(call).any(|n| n.kind().starts_with("macro_"))
            {
                continue;
            }
            let filename = arg.named_child(0) == Some(string)
                || string
                    .parent()
                    .filter(|n| n.kind() == "named_expr")
                    .and_then(|n| n.child_by_field_name("name"))
                    .is_some_and(|id| doc.source(id) == "filename");
            let direct = filename
                && call
                    .child_by_field_name("receiver")
                    .is_some_and(|r| doc.source(r).trim_start_matches("::") == "ECR")
                && matches!(doc.source(method), "render" | "embed" | "def_to_s");
            let Some(literal) = doc
                .source(string)
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
            else {
                continue;
            };
            if !direct && !literal.ends_with(".ecr") && !literal.ends_with(".cr") {
                continue;
            }
            let relative = literal.strip_prefix("#{__DIR__}/");
            let path = relative.unwrap_or(literal);
            let path = path.strip_prefix("./").unwrap_or(path);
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
                at: method.start_byte(),
                direct,
            });
        }
        if doc.text.contains("read_file") || Site::possible_generator(&doc.text) {
            for (at, _) in doc.text.match_indices("{{") {
                if let Some(expr) = root.named_descendant_for_byte_range(at, at + 2)
                    && expr.kind() == "macro_expression"
                    && !ancestors(expr).any(|n| n.kind() == "macro_def")
                {
                    // Only a direct splice can insert the generated code.
                    // Resolve the generator in the caller's project at query time.
                    let direct = expr
                        .named_child(0)
                        .filter(|n| n.child_by_field_name("receiver").is_none())
                        .and_then(|n| n.child_by_field_name("method"))
                        .is_some_and(|m| doc.source(m) == "run");
                    if direct || doc.source(expr).contains("read_file") {
                        sites.push(Site {
                            path: String::new(),
                            from_dir: false,
                            at,
                            direct,
                        });
                    }
                }
            }
        }
        sites
    }

    fn capture(
        &self,
        callers: &yields::Callers,
        call: Node<'a>,
        instance: bool,
        origin: Option<&trace::Origin>,
    ) -> Host {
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
                        uri: origin.map_or(self.uri, |o| o.uri).into(),
                        span: origin
                            .map_or_else(|| self.doc.span(id), |o| o.location(self.doc, id)),
                        binding: origin.map_or_else(
                            || self.doc.span(self.first_binding(id)),
                            |o| o.location(self.doc, self.first_binding(id)),
                        ),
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
        let mut partial = false;
        if !instance
            && !ancestors(call).any(|n| n.kind() == "method_def")
            && let [outer] = self.hosts.as_slice()
        {
            partial = outer.partial;
            for (name, value) in &outer.locals {
                locals.entry(name.clone()).or_insert_with(|| {
                    let mut capture = value.clone();
                    let prior = capture
                        .ty
                        .take()
                        .map(|name| Receiver { name, class: false });
                    capture.ty = self.narrow_named(None, call, prior, name).map(|r| r.name);
                    capture
                });
            }
        }
        Host {
            owner,
            locals,
            yielded: if instance {
                Default::default()
            } else {
                self.layout_yield(callers, call)
            },
            partial,
        }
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
    pub fn per_renderer(&mut self, definitions: bool, query: impl Fn(&Self) -> Value) -> Value {
        if self.hosts.len() < 2 {
            return query(self);
        }
        let mut result = Vec::new();
        for (i, host) in std::mem::take(&mut self.hosts).into_iter().enumerate() {
            self.hosts.push(host);
            // A literal may contain a captured variable from this renderer.
            self.inference = Default::default();
            let Value::Array(items) = query(self) else {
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
            if site.partial {
                types.add(UNKNOWN, false)?;
            }
        }
        types.name()
    }
}
