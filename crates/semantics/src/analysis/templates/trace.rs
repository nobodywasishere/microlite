//! Follow an insertion through ordinary macro calls. A generated file can
//! identify a template, but its old statements and coordinates are never
//! substituted for the live editor buffer.
use super::{Capture, Ctx, Document, Host, Node, Site, Snapshot, Span};
use crate::{index::Declaration, macros, project::Project, requires, syntax::ecr::Format};
use microlite_types::Limits;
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

const JBUILDER: &str = ".jbuilder";

// A framework can wrap Jbuilder.embed in several macros and derive the
// filename from the calling type. Collect every macro that leads there.
fn jbuilder_wrappers<'a>(macros: impl Iterator<Item = &'a Declaration>) -> BTreeSet<&'a str> {
    let macros: Vec<_> = macros
        .filter_map(|d| {
            let body = d.macro_scope.as_ref()?.template.as_deref()?;
            Some((d, body))
        })
        .collect();
    let mut names = BTreeSet::new();
    let mut pending: Vec<_> = macros
        .iter()
        .filter(|(d, _)| d.owner() == "Jbuilder" && d.name == "embed")
        .map(|(d, _)| d.name.as_str())
        .collect();
    while let Some(name) = pending.pop() {
        if names.insert(name) {
            pending.extend(
                macros
                    .iter()
                    .filter(|(_, body)| crate::syntax::offsets(body, name).next().is_some())
                    .map(|(d, _)| d.name.as_str()),
            );
        }
    }
    names
}

struct Query<'a> {
    snapshot: &'a Snapshot<'a>,
    callers: super::yields::Callers<'a>,
    path: &'a str,
    root: &'a str,
    outputs: BTreeSet<&'a str>,
    wrappers: BTreeSet<&'a str>,
    parents: crate::world::Scope<'a>,
    found: Vec<((bool, usize), Host)>,
    // Where the caller's own file starts the current chain of expansions.
    site: usize,
    // Only find out whether a call reaches the template. Inferring every
    // local at every unrelated render costs far more than expanding it.
    probe: bool,
}

impl<'a> Query<'a> {
    fn new(
        snapshot: &'a Snapshot<'a>,
        uri: &str,
        path: &'a str,
        root: &'a str,
        files: &'a crate::world::Scope<'a>,
    ) -> Self {
        let mut outputs = BTreeSet::new();
        let mut parents = vec![];
        if !root.is_empty() {
            let base = percent_decode_str(root).decode_utf8_lossy();
            let requested = path.strip_prefix(base.as_ref());
            for (key, index) in snapshot.template_files() {
                if key == uri
                    || !key.starts_with(root)
                    || Project::find(snapshot.projects, key).is_none_or(|p| p.root != root)
                {
                    continue;
                }
                if index.template_origins.is_empty() {
                    parents.push((key, index));
                } else if index.template_origins.iter().any(|s| {
                    requested.is_some() && requires::project_path(root, s).as_deref() == requested
                }) {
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
        let macros = files
            .iter()
            .filter(|(source, _)| source.starts_with(root))
            .flat_map(|(_, index)| &index.declarations);
        let wrappers = if path.ends_with(JBUILDER) {
            jbuilder_wrappers(macros)
        } else {
            macros.filter_map(|d| Site::wrapper(d, &names)).collect()
        };
        Self {
            wrappers,
            callers: super::yields::Callers::new(snapshot, files),
            snapshot,
            path,
            root,
            outputs,
            parents,
            found: Vec::new(),
            site: 0,
            probe: false,
        }
    }

    fn capture<'b>(
        &self,
        caller: &Ctx<'b>,
        call: Node<'b>,
        instance: bool,
        origin: Option<&Origin>,
    ) -> Host {
        if !self.probe {
            return caller.capture(&self.callers, call, instance, origin);
        }
        Host {
            yielded: Default::default(),
            partial: false,
            owner: caller.implicit(call),
            locals: Default::default(),
        }
    }

    // Any action can render a Jbuilder template by convention, so nothing in
    // the caller's text rules it out. Keep the calls that lead to this one.
    fn retain_renders(&mut self, caller: &Ctx, sites: &mut Vec<Site>) {
        let found = std::mem::take(&mut self.found);
        self.probe = true;
        sites.retain(|site| {
            let site = std::slice::from_ref(site);
            self.visit(caller, site, None, 0, &mut { Limits::TEMPLATE_SITES });
            !std::mem::take(&mut self.found).is_empty()
        });
        self.probe = false;
        self.found = found;
    }

    fn indexed(&self, path: &str) -> Option<String> {
        let relative = requires::project_path(self.root, path)?;
        requires::spellings(&relative)
            .map(|name| format!("{}{name}", self.root))
            .find(|key| {
                self.snapshot.open.contains_key(key) || self.snapshot.sources.contains_key(key)
            })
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
        if site.path.is_empty() {
            return site.direct || !self.outputs.is_empty();
        }
        self.priority(source, site).is_some()
            || self
                .outputs
                .iter()
                .any(|name| site.matches(source, &percent_decode_str(name).decode_utf8_lossy()))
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
        caller: &Ctx,
        sites: &[Site],
        origin: Option<&Origin>,
        depth: usize,
        remaining: &mut usize,
    ) {
        if Limits::reached("TEMPLATE_DEPTH", depth >= Limits::TEMPLATE_DEPTH)
            || Limits::reached("TEMPLATE_SITES", *remaining == 0)
        {
            return;
        }
        let doc = caller.doc;
        let root = doc.tree.root_node();
        let mut visited = BTreeSet::new();
        for site in sites {
            if self.found.len() > Limits::TEMPLATE_HOSTS
                || Limits::reached("TEMPLATE_SITES", *remaining == 0)
            {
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
                    d.owner() == "ECR"
                        && d.macro_scope.is_some()
                        && self
                            .snapshot
                            .stdlib_root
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
                            self.capture(caller, call, name == "def_to_s", origin),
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
            if depth == 0 {
                self.site = call.start_byte();
            }
            let owner = caller.implicit(call);
            let ctx = macros::Context {
                inputs: caller
                    .program
                    .inputs
                    .map(|view| view.at(location.map_or(caller.uri, |(uri, _)| uri))),
                owners: caller.queries.names.program,
                files: &caller.program.files,
                owner: &owner.name,
                target: caller.program.target,
                uri: caller.uri,
                // Generated text has its own offsets, which can't be compared
                // with declarations in the file. Adding the depth keeps the
                // fresh variables of nested expansions distinct.
                before: self.site + depth,
            };
            let definition_line = location.map_or(0, |(_, d)| d.range.start_line());
            let mode = macros::Invocation::Trace {
                template,
                line: definition_line,
                indexed: &|path| self.indexed(path).is_some(),
            };
            let Some(trace) = ctx.expand(doc, call, mode) else {
                continue;
            };
            // A prebuilt splice can transform several templates. An SDK
            // generator identifies the exact template even mid-edit.
            let mut insertions = Vec::new();
            for (at, path) in &trace.effects.reads {
                if self
                    .indexed(path)
                    .is_some_and(|key| self.outputs.contains(key.as_str()))
                {
                    insertions.push((*at, true));
                }
            }
            for (at, path) in &trace.effects.renders {
                if self
                    .indexed(path)
                    .is_some_and(|key| percent_decode_str(&key).decode_utf8_lossy() == self.path)
                {
                    insertions.push((*at, false));
                }
            }
            if insertions.is_empty()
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
            let mut generated = caller.nested(caller.uri, &fragment);
            generated
                .hosts
                .push(self.capture(caller, call, false, origin));
            let mapped = location.map(|(uri, d)| Origin {
                uri,
                source: d.range,
                fallback: d.selection,
                literals: &trace.effects.literals,
            });
            for (at, partial) in insertions {
                let Some(marker) = fragment
                    .tree
                    .root_node()
                    .named_descendant_for_byte_range(at, at + 3)
                    .filter(|node| node.kind() == "nil")
                else {
                    continue;
                };
                let mut host = self.capture(&generated, marker, false, mapped.as_ref());
                host.partial |= partial;
                if self.path.ends_with(JBUILDER) {
                    generated.bind_json(&mut host);
                }
                self.found.push(((true, 0), host));
            }
            let mut nested = Site::collect(&fragment);
            self.wrapper_sites(&fragment, &mut nested);
            self.visit(&generated, &nested, mapped.as_ref(), depth + 1, remaining);
            caller.depend_on(&generated);
        }
    }
}

impl Ctx<'_> {
    // The template compiler wraps the source in Jbuilder.new do |json|.
    fn bind_json(&self, host: &mut Host) {
        if let Some((uri, d)) = self.constant_targets("Jbuilder").first() {
            host.locals.insert(
                "json".into(),
                Capture {
                    ty: Some(self.paths.member("Jbuilder").name),
                    uri: (*uri).into(),
                    span: d.selection,
                    binding: d.selection,
                },
            );
        }
    }

    pub(in crate::analysis) fn load_hosts(&mut self, snapshot: &Snapshot) {
        self.load_renderers(snapshot);
        // A partial, or a template nothing renders yet, still has a builder.
        if self.hosts.is_empty() && self.doc.format() == Format::Jbuilder {
            let mut host = Host {
                yielded: Default::default(),
                partial: false,
                owner: self.paths.instance(""),
                locals: Default::default(),
            };
            self.bind_json(&mut host);
            self.hosts.push(host);
        }
    }

    fn load_renderers(&mut self, snapshot: &Snapshot) {
        if self.doc.template.is_none() || !snapshot.is_template(self.uri) {
            return;
        }
        // Ordinary captures can include structural guesses. Rename must
        // neither reuse those captures nor populate the navigation cache.
        let cache = snapshot
            .open
            .get(self.uri)
            .filter(|_| !self.options.renaming && self.queries.names.program.is_some())
            .map(|file| &file.hosts);
        if let Some(hosts) = cache.and_then(|c| c.get()) {
            self.hosts.clone_from(hosts);
            return;
        }
        let outcome = self
            .queries
            .dependencies
            .capture(|| self.find_hosts(snapshot, &mut vec![], &mut { Limits::TEMPLATE_PARENTS }));
        if outcome.is_complete()
            && let Some(cache) = cache
        {
            let _ = cache.set(outcome.value.clone());
        }
        self.hosts = self.queries.dependencies.read(outcome);
    }

    // A nested view borrows only from parents that can themselves be
    // reached from a real caller. Don't initialize a parent's cache here:
    // that would wait for itself on a cycle and retain path-dependent results.
    fn find_hosts(
        &self,
        snapshot: &Snapshot,
        stack: &mut Vec<String>,
        remaining: &mut usize,
    ) -> Vec<Host> {
        if Limits::reached("TEMPLATE_DEPTH", stack.len() >= Limits::TEMPLATE_DEPTH)
            || Limits::reached("TEMPLATE_PARENTS", *remaining == 0)
            || stack.iter().any(|uri| uri == self.uri)
        {
            return vec![];
        }
        *remaining -= 1;
        stack.push(self.uri.into());
        let path = percent_decode_str(self.uri).decode_utf8_lossy();
        let root = Project::find(snapshot.projects, self.uri).map_or("", |p| p.root.as_str());
        let mut query = Query::new(snapshot, self.uri, &path, root, &self.program.files);
        let additional: BTreeSet<_> = query
            .wrappers
            .iter()
            .filter_map(|name| snapshot.spellings.files(name))
            .flatten()
            .collect();
        let parents = std::mem::take(&mut query.parents);
        for (source, index) in self
            .program
            .files
            .iter()
            .copied()
            .filter(|(uri, _)| *uri != self.uri)
            .chain(parents)
        {
            let wrapped = !query.wrappers.is_empty()
                && (additional.contains(source)
                    || snapshot.open.get(source).is_some_and(|f| {
                        query.wrappers.iter().any(|&name| f.doc.text.contains(name))
                    }));
            if !wrapped
                && !index.guarded_templates
                && !index.templates.iter().any(|s| query.candidate(source, s))
            {
                continue;
            }
            snapshot.with_caller(source, self.program.target, |doc| {
                let mut sites = if index.guarded_templates {
                    Site::collect(doc)
                } else {
                    index.templates.clone()
                };
                if wrapped {
                    query.wrapper_sites(doc, &mut sites);
                }
                let caller = self.nested(source, doc);
                if query.path.ends_with(JBUILDER) && doc.template.is_none() {
                    query.retain_renders(&caller, &mut sites);
                }
                if doc.template.is_none() {
                    query.visit(&caller, &sites, None, 0, &mut { Limits::TEMPLATE_SITES });
                } else if wrapped || sites.iter().any(|s| query.candidate(source, s)) {
                    for host in caller.find_hosts(snapshot, stack, remaining) {
                        let mut parent = self.nested(source, doc);
                        parent.hosts.push(host);
                        query.visit(&parent, &sites, None, 0, &mut { Limits::TEMPLATE_SITES });
                        self.depend_on(&parent);
                    }
                }
                self.depend_on(&caller);
            });
        }
        stack.pop();
        // Never present a truncated list as if it covered every renderer.
        if Limits::reached("TEMPLATE_HOSTS", query.found.len() > Limits::TEMPLATE_HOSTS) {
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
