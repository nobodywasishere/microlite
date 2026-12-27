//! Share document views, analysis and type caches across editor queries.

use super::*;
use crate::document::{Position, Span};
use std::borrow::Cow;

#[derive(Clone, Copy)]
pub struct Range<'a> {
    pub uri: &'a str,
    pub span: Span,
}

impl Range<'_> {
    pub fn offsets(&self, doc: &Document) -> Result<(usize, usize), AnalysisError> {
        let start = doc
            .byte_offset(self.span.start)
            .ok_or(AnalysisError::InvalidPosition)?;
        let end = doc
            .byte_offset(self.span.end)
            .ok_or(AnalysisError::InvalidPosition)?;
        if start > end {
            return Err(AnalysisError::InvalidPosition);
        }
        Ok((start, end))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Query {
    Hover,
    Definition,
    TypeDefinition,
    Implementation,
    Completion,
    SignatureHelp,
    InlayHint,
}

#[derive(Clone, Copy)]
pub struct Editor<'a> {
    pub method: Query,
    pub range: Range<'a>,
    pub compact_unknowns: Option<bool>,
}

impl<'a> Editor<'a> {
    pub fn at(uri: &'a str, start: crate::document::Position, method: Query) -> Self {
        Self {
            method,
            range: Range {
                uri,
                span: Span { start, end: start },
            },
            compact_unknowns: None,
        }
    }
}

pub enum Answer {
    Locations(Vec<crate::analysis::Location>),
    Hover(Option<microlite_ide::Hover>),
    Completion(Vec<microlite_ide::Completion>, bool),
    Imports(Vec<(String, crate::document::TextEdit)>),
    SignatureHelp(Option<microlite_ide::SignatureHelp>),
    Hints(Vec<microlite_ide::InlayHint>),
}

impl AnalysisHost {
    pub fn diagnostics(
        &mut self,
        uri: &str,
        syntax_only: bool,
    ) -> Result<Cow<'_, [crate::world::Diagnostic]>, AnalysisError> {
        if !self.workspace.open.contains_key(uri) {
            return Err(AnalysisError::MissingDocument);
        }
        let f = &self.workspace.open[uri];
        if self.workspace.index_state != IndexState::Ready || syntax_only {
            return Ok(Cow::Owned(crate::diagnostics::report(&f.doc, None).value));
        }
        if f.report.get().is_some() {
            return Ok(Cow::Borrowed(
                self.workspace.open[uri].report.get().unwrap(),
            ));
        }
        self.prepare_live(uri)?;
        let saved = self.take_types(uri);
        let f = &self.workspace.open[uri];
        let view = f.view(self.target(uri));
        let doc = view.map_or(&f.doc, |v| &v.doc);
        let mut graph = SearchGraphs::default();
        let files = {
            let _graph = super::profile::span("graph");
            self.reachable_in(uri, &mut graph)
        };
        let mut analysis = self.analysis_in(uri, doc, files, &self.macros.live, false);
        // Reports and editor queries share cached types, so both must
        // answer from the same evidence.
        analysis.options.sample_callers = true;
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
            return Err(AnalysisError::Cancelled);
        }
        let response = if report.is_complete() {
            Cow::Borrowed(f.report.get_or_init(|| report.value).as_slice())
        } else {
            Cow::Owned(report.value)
        };
        if view.is_none() {
            let memo = analysis
                .into_cached_types()
                .map(|value| self.type_memo(uri, value));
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
            let mut ctx = self.analysis_in(uri, doc, program.scope(self), &program.live, false);
            ctx.program.method_evidence =
                self.method_evidence(uri, &ctx.program.files, &program.live, &program.sdk);
            issues.retain(|d| d.code != "unresolved-type" || ctx.missing_annotation(d.range));
            if !issues.iter().any(|d| d.code == "unresolved-type") {
                break;
            }
        }
        Some(())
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
impl AnalysisHost {
    pub fn query(&mut self, request: Editor<'_>) -> Result<Answer, AnalysisError> {
        let uri = request.range.uri;
        if !self.workspace.open.contains_key(uri) {
            return Err(AnalysisError::MissingDocument);
        }
        // During indexing a direct source definition need not wait for
        // provisional macro expansion. Keep it out of the type cache and
        // retain the normal expansion path for generated targets.
        if self.workspace.index_state == IndexState::Scanning
            && request.method == Query::Definition
            && Project::find(&self.programs.projects, uri).is_some_and(Project::discovers_library)
            && !self.is_template(uri)
        {
            let result =
                self.query_in(request, self.reachable(uri), &self.macros.live, &mut None)?;
            if matches!(&result, Answer::Locations(items) if !items.is_empty()) {
                return Ok(result);
            }
        }
        // Reuse the scope checked against live expansions. A rebuild replaces
        // indexes and can invalidate this file's memo, so let it see the memo
        // and take a fresh view of both afterwards.
        let mut saved = self.take_types(uri);
        let files = if let Some(files) = self.live_files(uri) {
            files
        } else {
            self.memo.types.keep(saved);
            self.rebuild_live(uri)?;
            saved = self.take_types(uri);
            let _graph = super::profile::span("graph");
            self.reachable(uri)
        };
        let result = self.query_in(request, files, &self.macros.live, &mut saved);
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
                    .ok_or(AnalysisError::Cancelled)?;
                let extra =
                    self.query_in(request, program.scope(self), &program.live, &mut None)?;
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
        live: &crate::macros::Live,
        saved: &mut Option<TypeMemo>,
    ) -> Result<Answer, AnalysisError> {
        if self.cancelled() {
            return Err(AnalysisError::Cancelled);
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
        let compact = compact_unknowns.unwrap_or(true);
        let (doc, start, end) = if method == Query::InlayHint {
            let doc = view.map_or(&f.doc, |v| &v.doc);
            let (start, end) = range.offsets(doc)?;
            (doc, start, end)
        } else {
            let byte = f
                .doc
                .byte_offset(range.span.start)
                .ok_or(AnalysisError::InvalidPosition)?;
            let source = view.map_or(Some(&f.doc), |v| v.document_at(&f.doc, byte));
            let Some(doc) = source.filter(|doc| doc.in_code(byte)) else {
                return Ok(match method {
                    Query::Definition | Query::TypeDefinition | Query::Implementation => {
                        Answer::Locations(vec![])
                    }
                    Query::Completion => Answer::Completion(vec![], false),
                    Query::SignatureHelp => Answer::SignatureHelp(None),
                    _ => Answer::Hover(None),
                });
            };
            if method == Query::Completion
                && let Some(items) = self.require_completion(uri, doc, byte)
            {
                return Ok(Answer::Imports(items));
            }
            if method == Query::Definition
                && let Some(target) = self.partial_target(uri, doc, byte)
            {
                let start = Position {
                    line: 0,
                    character: 0,
                };
                let top = Span { start, end: start };
                return Ok(Answer::Locations(vec![microlite_ide::Location::new(
                    target, top,
                )]));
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
            let mut ctx = self.analysis_in(uri, alternate, files.clone(), live, false);
            ctx.options.sample_callers = true;
            ctx.receiver(call.child_by_field_name("receiver")?, 0)?;
            Some(ctx)
        });
        let cacheable = recovered.is_none() && view.is_none();
        let mut analysis =
            recovered.unwrap_or_else(|| self.analysis_in(uri, doc, files, live, false));
        analysis.options.compact_unknowns = compact;
        analysis.options.sample_callers = true;
        if cacheable && doc.template.is_none() {
            analysis.restore_types(previous.map(|m| m.value));
        }
        let answer = super::profile::span("answer");
        let result = match method {
            Query::InlayHint => Answer::Hints(microlite_ide::inlay_hints(&analysis, start, end)),
            Query::SignatureHelp => {
                Answer::SignatureHelp(microlite_ide::signature_help(&analysis, start))
            }
            Query::Hover => Answer::Hover(microlite_ide::hover(&analysis, start)),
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
                Answer::Completion(items, incomplete)
            }
        };
        drop(answer);
        if self.cancelled() {
            return Err(AnalysisError::Cancelled);
        }
        if cacheable {
            *saved = analysis
                .into_cached_types()
                .map(|value| self.type_memo(uri, value));
        }
        Ok(result)
    }
}
