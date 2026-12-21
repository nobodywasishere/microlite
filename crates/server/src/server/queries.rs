//! Share document views, analysis and type caches across editor queries.
use super::dispatch::{INVALID, Reply};
use super::params::{Editor, Query, Range};
use super::*;
use std::borrow::Cow;

// Keep navigation targets typed through program aggregation. Only the
// protocol boundary needs to allocate a JSON object for each location.
pub(super) enum Answer {
    Locations(Vec<crate::analysis::Location>),
    Rendered(Value),
}

impl Answer {
    pub(super) fn render(self) -> Value {
        match self {
            Self::Locations(items) => protocol::locations(&items),
            Self::Rendered(value) => value,
        }
    }
}

impl Server {
    /// Resolve navigation in the same program and alternates as LSP, without
    /// passing symbol identity through the wire format.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn definitions(
        &mut self,
        uri: &str,
        start: crate::document::Position,
    ) -> Result<Vec<crate::analysis::Location>, &'static str> {
        match profile::message("textDocument/definition", || {
            self.at_position(uri, start, Query::Definition)
        })? {
            Answer::Locations(items) => Ok(items),
            Answer::Rendered(_) => unreachable!("definition always returns locations"),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn hover_at(
        &mut self,
        uri: &str,
        start: crate::document::Position,
    ) -> Result<Value, &'static str> {
        profile::message("textDocument/hover", || {
            self.at_position(uri, start, Query::Hover)
        })
        .map(Answer::render)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn at_position(
        &mut self,
        uri: &str,
        start: crate::document::Position,
        method: Query,
    ) -> Result<Answer, &'static str> {
        self.query(Editor {
            method,
            range: Range {
                uri,
                span: crate::document::Span { start, end: start },
            },
            compact_unknowns: None,
        })
        .map_err(|(_, reason)| reason)
    }

    // Additional files can add candidates even for a known receiver.
    fn completion_list(&self, items: Value, incomplete: bool) -> Value {
        if incomplete || self.workspace.index_state != IndexState::Ready {
            json!({"isIncomplete": true, "items": items})
        } else {
            items
        }
    }
}
impl AnalysisHost {
    pub(super) fn diagnostic(&mut self, uri: &str, syntax_only: bool) -> Reply {
        let f = self.workspace.open.get(uri).ok_or(INVALID)?;
        if self.workspace.index_state != IndexState::Ready || syntax_only {
            return Ok(protocol::report(
                &crate::diagnostics::report(&f.doc, None).value,
            ));
        }
        if let Some(report) = f.report.get() {
            return Ok(protocol::report(report));
        }
        self.prepare_live(uri)?;
        let f = &self.workspace.open[uri];
        let view = f.view(self.target(uri));
        let doc = view.map_or(&f.doc, |v| &v.doc);
        let saved = self.memo.types.take(uri);
        let mut graph = SearchGraphs::default();
        let files = {
            let _graph = super::profile::span("graph");
            self.reachable_in(uri, &mut graph)
        };
        let mut analysis = self.analysis_in(uri, doc, files, false);
        if !graph.incomplete && doc.template.is_none() {
            let _evidence = super::profile::span("evidence");
            analysis.program.method_evidence = self.method_evidence(
                uri,
                &analysis.program.files,
                &self.macros.live,
                &self.macros.sdk,
            );
        }
        if view.is_none() && doc.template.is_none() {
            analysis.restore_types(saved.map(|m| m.value));
        }
        let mut report = {
            let _answer = super::profile::span("answer");
            crate::diagnostics::report(&f.doc, Some(&analysis))
        };
        if report.value.iter().any(|d| d.code == "unresolved-type")
            && self
                .check_other_programs(uri, doc, &graph, &mut report.value)
                .is_none()
        {
            report.value.retain(|d| d.code != "unresolved-type");
        }
        if self.cancelled() {
            return Err(dispatch::CANCELLED);
        }
        let response = protocol::report(&report.value);
        if report.is_complete() {
            let _ = f.report.set(report.value);
        }
        if view.is_none() {
            let memo = analysis
                .into_cached_types()
                .map(|value| self.memo.revisions.memo(uri.to_owned(), value));
            self.memo.types.keep(memo);
        }
        Ok(response)
    }

    // Only pay for additional expansions when the preferred program has
    // unresolved annotations. Never combine declarations from separate roots.
    fn check_other_programs(
        &self,
        uri: &str,
        doc: &Document,
        primary: &SearchGraphs,
        issues: &mut Vec<crate::world::Diagnostic>,
    ) -> Option<()> {
        let mut roots: Vec<_> = self.program_roots(uri).into_iter().skip(1).collect();
        if let Some(project) = Project::find(&self.programs.projects, uri) {
            // Outside an explicit entrypoint, program_files falls back to
            // the file alone. That cannot prove a type is unavailable.
            if !project.discovers_library()
                && !primary
                    .roots
                    .values()
                    .any(|files| files.iter().any(|(path, _)| *path == uri))
            {
                return None;
            }
            for other in project.other_programs() {
                // The current file view and conditional imports depend on flags.
                if other.target != project.program().target {
                    return None;
                }
                for entry in &other.entries {
                    roots.push(self.imports(&project.root, entry).into_iter().next()?);
                }
            }
        }
        if !self.certain_program(uri) {
            return None;
        }
        let mut graph = SearchGraphs::default();
        for root in roots {
            let (files, _) = self.program_and_prelude(uri, &mut graph, Some(&root));
            if graph.incomplete {
                return None;
            }
            if !files.iter().any(|(path, _)| *path == uri) {
                continue;
            }
            let program = self.alternate(uri, &root, &mut graph)?;
            let mut ctx = self.analysis_in(uri, doc, program.scope(self), false);
            ctx.program.method_evidence = self.method_evidence(
                uri,
                &ctx.program.files,
                &program.live,
                program.sdk.as_ref().unwrap_or(&self.macros.sdk),
            );
            issues.retain(|d| d.code != "unresolved-type" || ctx.missing_annotation(d.range));
            if !issues.iter().any(|d| d.code == "unresolved-type") {
                break;
            }
        }
        Some(())
    }

    pub(super) fn code_action(&self, range: Range<'_>, quickfixes: bool) -> Reply {
        let uri = range.uri;
        let f = self.workspace.open.get(uri).ok_or(INVALID)?;
        let (start, end) = range.offsets(&f.doc)?;
        if !quickfixes {
            return Ok(json!([]));
        }
        let fixes = crate::diagnostics::actions(&f.doc, start, end);
        Ok(protocol::actions(uri, f.doc.version, fixes))
    }
}
impl AnalysisHost {
    // Watchers and scans can disagree about casing and drive encoding.
    // Fold only local Windows shard keys. Keep source URIs and symbols exact.
    pub(super) fn shard_key<'a>(&self, dir: &'a str) -> Cow<'a, str> {
        if !self.workspace.windows_files || !dir.starts_with("file://") {
            return dir.into();
        }
        let key = dir.to_ascii_lowercase();
        if let Some((drive, rest)) = key
            .strip_prefix("file:///")
            .and_then(|s| s.split_once("%3a/"))
            && drive.len() == 1
            && drive.as_bytes()[0].is_ascii_alphabetic()
        {
            return format!("file:///{drive}:/{rest}").into();
        }
        key.into()
    }

    // Use the nearest manifest, even in a monorepo. The SDK and installed
    // shards can also arrive as source-only trees without a manifest.
    pub(super) fn shard<'a>(&self, uri: &'a str) -> Cow<'a, str> {
        match self.shard_key(uri) {
            Cow::Borrowed(uri) => self.shard_prefix(uri).into(),
            Cow::Owned(mut uri) => {
                uri.truncate(self.shard_prefix(&uri).len());
                uri.into()
            }
        }
    }

    fn shard_prefix<'a>(&self, uri: &'a str) -> &'a str {
        let prefix = |dir: &str| {
            let root = self.shard_key(dir);
            uri.starts_with(root.as_ref()).then(|| &uri[..root.len()])
        };
        if let Some(root) = self.workspace.stdlib_root.as_deref().and_then(prefix) {
            return root;
        }
        let workspace = self
            .programs
            .projects
            .iter()
            .find_map(|p| prefix(&p.root))
            .unwrap_or_default();
        let root = uri
            .rmatch_indices('/')
            .map(|(i, _)| &uri[..=i])
            .take_while(|dir| dir.len() > workspace.len())
            .find(|dir| self.programs.shard_roots.contains(*dir))
            .unwrap_or(workspace);
        let mut rest = &uri[root.len()..];
        if root.is_empty()
            && let Some((prefix, _)) = uri.rsplit_once("/lib/")
        {
            rest = &uri[prefix.len() + 1..];
        }
        while let Some((_, tail)) = rest.strip_prefix("lib/").and_then(|s| s.split_once('/')) {
            rest = tail;
        }
        &uri[..uri.len() - rest.len()]
    }
}
impl Server {
    pub(super) fn query(&mut self, request: Editor<'_>) -> Reply<Answer> {
        let uri = request.range.uri;
        if !self.workspace.open.contains_key(uri) {
            return Err(INVALID);
        }
        // During indexing a direct source definition need not wait for
        // provisional macro expansion. Keep it out of the type cache and
        // retain the normal expansion path for generated targets.
        if self.workspace.index_state == IndexState::Scanning
            && request.method == Query::Definition
            && Project::find(&self.programs.projects, uri).is_some_and(Project::discovers_library)
            && !self.is_template(uri)
        {
            let result = self.query_in(request, self.reachable(uri), &mut None)?;
            if matches!(&result, Answer::Locations(items) if !items.is_empty()) {
                return Ok(result);
            }
        }
        // Reuse the scope checked against live expansions. A rebuild replaces
        // indexes and can invalidate this file's memo, so let it see the memo
        // and take a fresh view of both afterwards.
        let mut saved = self.memo.types.take(uri);
        let files = if let Some(files) = self.live_files(uri) {
            files
        } else {
            self.memo.types.keep(saved);
            self.rebuild_live(uri)?;
            saved = self.memo.types.take(uri);
            let _graph = super::profile::span("graph");
            self.reachable(uri)
        };
        let result = self.query_in(request, files, &mut saved);
        self.memo.types.keep(saved);
        let mut answer = result?;
        // Membership and the SDK can change with every scan batch. Keep
        // opening results provisional until the index settles.
        if self.workspace.index_state == IndexState::Scanning {
            return Ok(answer);
        }
        if let Answer::Locations(out) = &mut answer {
            let mut graphs = SearchGraphs::default();
            for root in self.alternative_roots(uri) {
                let program = self
                    .alternate(uri, &root, &mut graphs)
                    .ok_or(dispatch::CANCELLED)?;
                let extra = self.query_in(request, program.scope(self), &mut None)?;
                if let Answer::Locations(locations) = extra {
                    for location in locations {
                        if !out.contains(&location) {
                            out.push(location);
                        }
                    }
                }
            }
        }
        Ok(answer)
    }

    fn query_in(
        &self,
        request: Editor<'_>,
        files: Scope<'_>,
        saved: &mut Option<TypeMemo>,
    ) -> Reply<Answer> {
        if self.cancelled() {
            return Err(dispatch::CANCELLED);
        }
        let Editor {
            method,
            range,
            compact_unknowns,
        } = request;
        let uri = range.uri;
        let f = &self.workspace.open[uri];
        let view = f.view(self.target(uri));
        // Display preferences are per request. They never change
        // the selected program or invalidate live macro expansion.
        let compact = compact_unknowns.unwrap_or(self.client.compact_unknowns);
        let (doc, start, end) = if method == Query::InlayHint {
            let doc = view.map_or(&f.doc, |v| &v.doc);
            let (start, end) = range.offsets(doc)?;
            (doc, start, end)
        } else {
            let byte = f.doc.byte_offset(range.span.start).ok_or(INVALID)?;
            let source = view.map_or(Some(&f.doc), |v| v.document_at(&f.doc, byte));
            let Some(doc) = source.filter(|doc| doc.in_code(byte)) else {
                return Ok(match method {
                    Query::Definition | Query::TypeDefinition | Query::Implementation => {
                        Answer::Locations(vec![])
                    }
                    Query::Completion => Answer::Rendered(self.completion_list(json!([]), false)),
                    _ => Answer::Rendered(Value::Null),
                });
            };
            if method == Query::Completion
                && let Some(items) = self.require_completion(uri, doc, byte)
            {
                return Ok(Answer::Rendered(self.completion_list(items, false)));
            }
            (doc, byte, byte)
        };

        let split = if matches!(method, Query::Completion | Query::Hover) {
            doc.split_condition(start)
        } else {
            None
        };
        let previous = saved.take();
        // Keep the real continuation when splitting it loses the only
        // evidence. Temporary syntax node IDs must never enter the cache.
        let recovered = split.as_ref().and_then(|(alternate, dot)| {
            let call = alternate
                .tree
                .root_node()
                .named_descendant_for_byte_range(*dot, *dot + 1)?;
            let ctx = self.analysis_in(uri, alternate, files.clone(), false);
            ctx.receiver(call.child_by_field_name("receiver")?, 0)?;
            Some(ctx)
        });
        let cacheable = recovered.is_none() && view.is_none();
        let mut analysis = recovered.unwrap_or_else(|| self.analysis_in(uri, doc, files, false));
        analysis.options.compact_unknowns = compact;
        if cacheable && doc.template.is_none() {
            analysis.restore_types(previous.map(|m| m.value));
        }
        let answer = super::profile::span("answer");
        let result = match method {
            Query::InlayHint => Answer::Rendered(protocol::inlay_hints(
                microlite_ide::inlay_hints(&analysis, start, end),
            )),
            Query::SignatureHelp => Answer::Rendered(protocol::signature_help(
                microlite_ide::signature_help(&analysis, start),
            )),
            Query::Hover => {
                Answer::Rendered(protocol::hover(microlite_ide::hover(&analysis, start)))
            }
            Query::Implementation => {
                Answer::Locations(microlite_ide::implementation(&mut analysis, start))
            }
            Query::TypeDefinition => {
                Answer::Locations(microlite_ide::type_definition(&mut analysis, start))
            }
            Query::Definition => Answer::Locations(microlite_ide::definition(
                &mut analysis,
                start,
                |uri, path| self.imports(uri, path),
            )),
            Query::Completion => {
                let shard = self.shard(uri);
                let (items, incomplete) =
                    microlite_ide::completion(&mut analysis, start, |source| {
                        self.shard(source) == shard
                    });
                let items = protocol::completion(items, self.client.completion_label_details);
                Answer::Rendered(self.completion_list(items, incomplete))
            }
        };
        drop(answer);
        if self.cancelled() {
            return Err(dispatch::CANCELLED);
        }
        if cacheable {
            *saved = analysis
                .into_cached_types()
                .map(|value| self.memo.revisions.memo(uri.to_owned(), value));
        }
        Ok(result)
    }
}
