//! Follow an insertion through ordinary macro calls. A generated file can
//! identify a template, but its old statements and coordinates are never
//! substituted for the live editor buffer.
use super::{Analysis, Document, Host, Node, Server, Site, Span};
use crate::{macros, project::Project, requires};
use percent_encoding::percent_decode_str;
use std::collections::BTreeSet;

pub(super) struct Origin<'a> {
    pub uri: &'a str,
    source: Span,
    fallback: Span,
    literals: &'a [(std::ops::Range<usize>, Span)],
}

impl Origin<'_> {
    // Literal bindings can navigate back into the macro definition. A
    // computed identifier has no verbatim source, so use its macro instead.
    pub fn location(&self, doc: &Document, node: Node) -> Span {
        for (range, start) in self.literals {
            if range.contains(&node.start_byte()) && node.end_byte() <= range.end {
                let old = doc.byte_span(range.start, range.start);
                if let Some(span) = doc.span(node).rebase(old, start.shifted(self.source)) {
                    return span;
                }
            }
        }
        self.fallback
    }
}

struct Query<'a> {
    server: &'a Server,
    callers: super::yields::Callers<'a>,
    path: &'a str,
    root: &'a str,
    outputs: BTreeSet<&'a str>,
    wrappers: BTreeSet<&'a str>,
    parents: crate::server::Scope<'a>,
    found: Vec<((bool, usize), Host)>,
}

// File names in pragmas and read_file calls are relative to the selected
// project, outside the require graph. Never search by suffix for these.
fn project_path(root: &str, filename: &str) -> Option<String> {
    let mut path = filename.replace('\\', "/");
    let base = percent_decode_str(root).decode_utf8().ok()?;
    if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
        let mut directory = base.strip_prefix("file://")?.to_owned();
        if path.as_bytes().get(1) == Some(&b':') {
            directory = directory.trim_start_matches('/').into();
            if !directory.starts_with(|c: char| c.is_ascii_alphabetic()) {
                return None;
            }
            directory[..1].make_ascii_lowercase();
            path[..1].make_ascii_lowercase();
        }
        path = path.strip_prefix(&directory)?.into();
    }
    requires::relative(&base, &path)?
        .strip_prefix(base.as_ref())
        .map(str::to_owned)
}

impl<'a> Query<'a> {
    fn new(
        server: &'a Server,
        uri: &str,
        path: &'a str,
        root: &'a str,
        files: &'a crate::server::Scope<'a>,
    ) -> Self {
        let mut outputs = BTreeSet::new();
        let mut parents = vec![];
        if !root.is_empty() {
            let base = percent_decode_str(root).decode_utf8_lossy();
            let requested = path.strip_prefix(base.as_ref());
            for (key, index) in server.template_files() {
                if key == uri
                    || !key.starts_with(root)
                    || Project::find(&server.projects, key).is_none_or(|p| p.root != root)
                {
                    continue;
                }
                if index.template_origins.is_empty() {
                    parents.push((key, index));
                } else if index
                    .template_origins
                    .iter()
                    .any(|s| requested.is_some() && project_path(root, s).as_deref() == requested)
                {
                    outputs.insert(key);
                }
            }
        }
        // A macro may supply the whole filename. This is just a prefilter:
        // the call must still resolve to the declaration and expand to the file.
        let names: Vec<_> = outputs
            .iter()
            .copied()
            .chain([path])
            .filter_map(|s| s.rsplit('/').next())
            .map(|name| percent_decode_str(name).decode_utf8_lossy())
            .collect();
        let wrappers = files
            .iter()
            .filter(|(source, _)| source.starts_with(root))
            .flat_map(|(_, index)| &index.declarations)
            .filter_map(|d| {
                let body = d.macro_scope.as_ref()?.template.as_deref()?;
                names
                    .iter()
                    .any(|name| body.contains(name.as_ref()))
                    .then_some(d.name.as_str())
            })
            .collect();
        Self {
            wrappers,
            callers: super::yields::Callers::new(server, files),
            server,
            path,
            root,
            outputs,
            parents,
            found: Vec::new(),
        }
    }

    fn indexed(&self, path: &str) -> Option<String> {
        let relative = project_path(self.root, path)?;
        requires::spellings(&relative)
            .map(|name| format!("{}{name}", self.root))
            .find(|key| self.server.open.contains_key(key) || self.server.sources.contains_key(key))
    }

    // Absolute and project-relative paths can refer to the same template.
    // Only fall back to a basename if the precise file is absent.
    fn priority(&self, source: &str, site: &Site) -> Option<(bool, usize)> {
        if !site.from_dir
            && let Some(path) = site.path.strip_prefix('/')
            && let Some(indexed) = self.indexed(path)
        {
            return (percent_decode_str(&indexed).decode_utf8_lossy() == self.path)
                .then_some((true, 0));
        }
        site.matches(source, self.path).then(|| site.specificity())
    }

    fn candidate(&self, source: &str, site: &Site) -> bool {
        self.priority(source, site).is_some()
            || self.outputs.iter().any(|name| {
                site.path.is_empty()
                    || site.matches(source, &percent_decode_str(name).decode_utf8_lossy())
            })
    }

    fn wrapper_sites(&self, doc: &Document, sites: &mut Vec<Site>) {
        let root = doc.tree.root_node();
        for &name in &self.wrappers {
            for (at, _) in doc.text.match_indices(name) {
                let Some(id) = root.named_descendant_for_byte_range(at, at + name.len()) else {
                    continue;
                };
                if id.kind() == "identifier"
                    && doc.source(id) == name
                    && !super::ancestors(id).any(|n| n.kind().starts_with("macro_"))
                {
                    sites.push(Site {
                        at,
                        direct: false,
                        path: String::new(),
                        from_dir: false,
                    });
                }
            }
        }
    }

    fn visit(
        &mut self,
        caller: &Analysis,
        sites: &[Site],
        origin: Option<&Origin>,
        depth: usize,
        remaining: &mut usize,
    ) {
        if depth >= 8 || *remaining == 0 {
            return;
        }
        let doc = caller.doc;
        let root = doc.tree.root_node();
        let mut visited = BTreeSet::new();
        for site in sites {
            if self.found.len() > 64 || *remaining == 0 {
                return;
            }
            if depth == 0 && !site.path.is_empty() && !self.candidate(caller.uri, site) {
                continue;
            }
            let Some(token) = root.named_descendant_for_byte_range(site.at, site.at + 1) else {
                continue;
            };
            let inline = token.kind() == "macro_expression";
            let (call, template, location) = if inline {
                (token, "", None)
            } else {
                let call = match token.parent() {
                    Some(n) if n.child_by_field_name("method") == Some(token) => n,
                    _ if site.path.is_empty()
                        && caller.local(token).is_none()
                        && !super::named_key(token) =>
                    {
                        token
                    }
                    _ => continue,
                };
                let name = doc.source(token);
                let targets = caller.targets(token, site.at);
                let sdk = targets.iter().all(|(uri, d)| {
                    d.owner == "ECR"
                        && d.macro_scope.is_some()
                        && self
                            .server
                            .stdlib_root
                            .as_ref()
                            .is_some_and(|root| uri.starts_with(root))
                });
                let builtin = site.direct
                    && sdk
                    && call
                        .child_by_field_name("receiver")
                        .is_some_and(|r| caller.resolve_type(r, doc.source(r)) == "ECR");
                // Standalone buffers can lack a shard's template helpers.
                // A resolved method or an explicit receiver takes precedence.
                let fallback = targets.is_empty()
                    && call.child_by_field_name("receiver").is_none()
                    && matches!(
                        name,
                        "render" | "embed" | "layout" | "render_html" | "def_to_s"
                    )
                    && site.path.ends_with(".ecr");
                if builtin || fallback {
                    if let Some(priority) = self.priority(caller.uri, site) {
                        self.found.push((
                            priority,
                            caller.capture(&self.callers, call, name == "def_to_s", origin),
                        ));
                    }
                    continue;
                }
                let mut candidates = targets.into_iter().filter(|(_, d)| {
                    d.macro_scope.is_some() && crate::parameters::accepts_call(doc, call, d)
                });
                let Some((uri, d)) = candidates.next() else {
                    continue;
                };
                if candidates.next().is_some() {
                    continue;
                }
                let Some(template) = d.macro_scope.as_ref().and_then(|s| s.template.as_deref())
                else {
                    continue;
                };
                (call, template, Some((uri, d)))
            };
            if !visited.insert(call.start_byte()) {
                continue;
            }
            *remaining -= 1;
            let owner = caller.implicit(call);
            let ctx = macros::Context {
                owners: caller.names.program,
                files: &caller.files,
                owner: &owner.name,
                target: caller.target,
                uri: caller.uri,
                before: call.start_byte(),
            };
            let Some(trace) = macros::trace_template(&ctx, template, doc, call, &|path| {
                self.indexed(path).is_some()
            }) else {
                continue;
            };
            let reads: Vec<_> = trace
                .reads
                .iter()
                .filter(|(_, path)| {
                    self.indexed(path)
                        .is_some_and(|key| self.outputs.contains(key.as_str()))
                })
                .collect();
            if reads.is_empty()
                && !Site::possible_text(&trace.source)
                && !self
                    .wrappers
                    .iter()
                    .any(|&name| trace.source.contains(name))
            {
                continue;
            }
            let fragment = Document::new(&mut crate::parser(), trace.source, 0);
            if fragment.tree.root_node().has_error() {
                continue;
            }
            let mut generated =
                Analysis::new(caller.uri, &fragment, caller.files.clone(), caller.target);
            generated.names.program = caller.names.program;
            generated
                .hosts
                .push(caller.capture(&self.callers, call, false, origin));
            let mapped = location.map(|(uri, d)| Origin {
                uri,
                source: d.range,
                fallback: d.selection,
                literals: &trace.literals,
            });
            for (at, _) in reads {
                let Some(marker) = fragment
                    .tree
                    .root_node()
                    .named_descendant_for_byte_range(*at, *at + 3)
                    .filter(|node| node.kind() == "nil")
                else {
                    continue;
                };
                let mut host = generated.capture(&self.callers, marker, false, mapped.as_ref());
                host.partial = true;
                self.found.push(((true, 0), host));
            }
            let mut nested = Analysis::render_sites(&fragment);
            self.wrapper_sites(&fragment, &mut nested);
            self.visit(&generated, &nested, mapped.as_ref(), depth + 1, remaining);
        }
    }
}

impl Analysis<'_> {
    pub(crate) fn load_hosts(&mut self, server: &Server) {
        if self.doc.template.is_none() || !server.is_template(self.uri) {
            return;
        }
        self.hosts = if let Some(file) = server.open.get(self.uri)
            && self.names.program.is_some()
        {
            file.hosts
                .get_or_init(|| self.find_hosts(server, &mut vec![], &mut 32))
                .clone()
        } else {
            self.find_hosts(server, &mut vec![], &mut 32)
        };
    }

    // A nested view borrows only from parents that can themselves be
    // reached from a real caller. Don't initialize a parent's cache here:
    // that would wait for itself on a cycle and retain path-dependent results.
    fn find_hosts(
        &self,
        server: &Server,
        stack: &mut Vec<String>,
        remaining: &mut usize,
    ) -> Vec<Host> {
        if stack.len() >= 8 || *remaining == 0 || stack.iter().any(|uri| uri == self.uri) {
            return vec![];
        }
        *remaining -= 1;
        stack.push(self.uri.into());
        let path = percent_decode_str(self.uri).decode_utf8_lossy();
        let root = Project::find(&server.projects, self.uri).map_or("", |p| p.root.as_str());
        let mut query = Query::new(server, self.uri, &path, root, &self.files);
        let additional: BTreeSet<_> = query
            .wrappers
            .iter()
            .filter_map(|name| server.spellings.files(name))
            .flatten()
            .collect();
        let parents = std::mem::take(&mut query.parents);
        for (source, index) in self
            .files
            .iter()
            .copied()
            .filter(|(uri, _)| *uri != self.uri)
            .chain(parents)
        {
            let wrapped = !query.wrappers.is_empty()
                && (additional.contains(source)
                    || server.open.get(source).is_some_and(|f| {
                        query.wrappers.iter().any(|&name| f.doc.text.contains(name))
                    }));
            if !wrapped
                && !index.guarded_templates
                && !index.templates.iter().any(|s| query.candidate(source, s))
            {
                continue;
            }
            server.with_caller(source, self.target, |doc| {
                let mut sites = if index.guarded_templates {
                    Analysis::render_sites(doc)
                } else {
                    index.templates.clone()
                };
                if wrapped {
                    query.wrapper_sites(doc, &mut sites);
                }
                let mut caller = Analysis::new(source, doc, self.files.clone(), self.target);
                caller.names.program = self.names.program;
                if doc.template.is_none() {
                    query.visit(&caller, &sites, None, 0, &mut 64);
                } else if wrapped || sites.iter().any(|s| query.candidate(source, s)) {
                    for host in caller.find_hosts(server, stack, remaining) {
                        let mut parent =
                            Analysis::new(source, doc, self.files.clone(), self.target);
                        parent.names.program = self.names.program;
                        parent.hosts.push(host);
                        query.visit(&parent, &sites, None, 0, &mut 64);
                    }
                }
            });
        }
        stack.pop();
        // Never present a truncated list as if it covered every renderer.
        if query.found.len() > 64 {
            return vec![];
        }
        let best = query.found.iter().map(|(priority, _)| *priority).max();
        query
            .found
            .into_iter()
            .filter(|(p, _)| Some(*p) == best)
            .map(|(_, h)| h)
            .collect()
    }
}
