mod carry;
mod discovery;
mod dispatch;
mod expansions;
mod graph_cache;
mod host;
pub use host::*;
mod inputs;
#[cfg(not(target_arch = "wasm32"))]
pub mod inspection;
mod params;
mod profile;
#[cfg(test)]
mod project;
mod protocol;
mod queries;
pub use queries::{Answer, Editor, Query, Range};
mod references;
mod requires;
mod revisions;
use revisions::{ChangeSet, Memo, Revisions, TypeMemo, TypeMemos};
mod search;
mod symbols;
pub use references::{FileEdits, Rename};
mod sync;
mod view;
use crate::occurrences::{Source, Spellings};
use crate::world::{MethodEvidence, OpenFile, Scope, SearchGraphs, Snapshot};
use crate::{
    analysis::Ctx,
    document::Document,
    index::{Index, cache::IndexCache},
    project::{Project, ProjectImports},
};
pub use protocol::{DocumentExt, SpanExt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
pub use symbols::IndexExt;
pub use sync::DocumentChange;
use tree_sitter::Parser;
pub use view::{AnalysisError, AnalysisView};

type GraphMemo = Memo<(String, String), CachedGraph>;

struct CachedGraph {
    paths: Vec<String>,
    incomplete: bool,
}

// Keep at most one displaced SDK, either from a file switch or a single
// incompatible edit. An edited graph must revalidate against its old index
// before it can participate in lookup again.
struct PreviousSdk {
    graph: crate::macros::Live,
    edit: Option<(String, Index)>,
}

#[derive(PartialEq)]
enum IndexState {
    Scanning,
    Ready,
    // Navigation can use the available files. Rename and semantic
    // diagnostics still need a complete view of the program.
    Incomplete,
}

#[derive(Default)]
struct AnalysisCache {
    types: TypeMemos,
    // The edited file's types, carried across an edit and kept after eviction.
    carried: Option<TypeMemo>,
    references: VecDeque<references::CachedReferences>,
    revisions: Revisions,
}

struct ClientState {
    compact_unknowns: bool,
    completion_label_details: bool,
}

impl Default for ClientState {
    fn default() -> Self {
        Self {
            compact_unknowns: true,
            completion_label_details: false,
        }
    }
}

#[derive(Default)]
struct ExpansionState {
    inputs: Mutex<inputs::Cache>,
    expansions: expansions::Expansions,
    live: crate::macros::Live,
    // A graph an edit displaced, kept to compare with its rebuild.
    displaced_live: Option<Box<crate::macros::Live>>,
    sdk: crate::macros::Live,
    previous_sdk: Option<Box<PreviousSdk>>,
    macro_api: crate::analysis::macro_api::MacroApi,
}

struct Programs {
    graph_cache: Option<IndexCache>,
    graph_snapshot: Mutex<Option<graph_cache::GraphSnapshot>>,
    // Only project entrypoints and SDK preludes are shared. Keep URIs, never
    // borrowed or stale indexes. A leaf file's own graph is short lived.
    graphs: Mutex<Vec<GraphMemo>>,
    alternates: Mutex<VecDeque<std::sync::Arc<discovery::Alternate>>>,
    discovery: OnceLock<HashMap<String, discovery::Discovery>>,
    projects: Vec<Project>,
    shard_roots: HashSet<String>,
    default_target: crate::target::Target,
}

impl Default for Programs {
    fn default() -> Self {
        Self {
            graph_cache: None,
            graph_snapshot: Mutex::default(),
            graphs: Mutex::default(),
            alternates: Mutex::default(),
            discovery: OnceLock::new(),
            projects: vec![],
            shard_roots: HashSet::new(),
            default_target: crate::target::Target::detect(&Value::Null, vec![], None),
        }
    }
}

struct Workspace {
    // Only the initial on-disk indexes share a permanent table. A replacement
    // owns its generation so discarded edits and saves can release their IDs.
    paths: crate::types::Interner,
    parser: Parser,
    sdk_cache: Option<IndexCache>,
    project_cache: Option<IndexCache>,
    windows_files: bool,
    // Retain workspace text for on-demand reference searches, never SDK trees.
    sources: BTreeMap<String, Source>,
    spellings: Spellings,
    index_state: IndexState,
    disk: BTreeMap<String, Index>,
    stdlib_root: Option<String>,
    open: BTreeMap<String, OpenFile>,
}

impl Workspace {
    fn matches_disk(&self, uri: &str, doc: &Document) -> bool {
        self.sources
            .get(uri)
            .is_some_and(|s| s.template == doc.template.is_some() && s.text == doc.text)
    }

    fn index(&self, path: &str) -> Option<(&str, &Index)> {
        self.open
            .get_key_value(path)
            .map(|(uri, file)| (uri.as_str(), &file.index))
            .or_else(|| {
                self.disk
                    .get_key_value(path)
                    .map(|(uri, index)| (uri.as_str(), index))
            })
    }
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            paths: Default::default(),
            parser: crate::parser(),
            sdk_cache: None,
            project_cache: None,
            windows_files: cfg!(windows),
            sources: BTreeMap::new(),
            spellings: Spellings::default(),
            index_state: IndexState::Ready,
            disk: BTreeMap::new(),
            stdlib_root: None,
            open: BTreeMap::new(),
        }
    }
}

/// Session preferences and wire dispatch. Existing embedders can continue
/// calling host operations through Server.
#[derive(Default)]
pub struct Server {
    client: ClientState,
    host: AnalysisHost,
}

impl std::ops::Deref for Server {
    type Target = AnalysisHost;
    fn deref(&self) -> &AnalysisHost {
        &self.host
    }
}
impl std::ops::DerefMut for Server {
    fn deref_mut(&mut self) -> &mut AnalysisHost {
        &mut self.host
    }
}

impl Server {
    // Only read requests can be interrupted. Even an already-cancelled
    // caller must apply document and project changes in their original order.
    pub fn request_cancellable(
        &mut self,
        message: Value,
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Option<Value> {
        if message.get("id").is_none() || !Self::is_query(message["method"].as_str()?) {
            return self.request(message);
        }
        self.host.set_cancellation(Some(Box::new(cancelled)));
        let reply = self.request(message);
        self.host.set_cancellation(None);
        reply
    }

    pub fn request(&mut self, message: Value) -> Option<Value> {
        let method = message["method"].as_str()?;
        let params = &message["params"];
        let response = if self.cancelled() {
            Err(dispatch::CANCELLED)
        } else {
            let response = profile::message(method, || self.dispatch(method, params));
            if self.cancelled() {
                Err(dispatch::CANCELLED)
            } else {
                response
            }
        };
        let id = message.get("id")?;
        Some(match response {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, reason)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":reason}})
            }
        })
    }

    // Apply a native document notification exactly once. The stored version
    // tells us whether a change took effect. An editor can reopen at version 1.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn sync_and_publish(
        &mut self,
        method: &str,
        params: &Value,
        versioned: bool,
    ) -> Option<Value> {
        let uri = params["textDocument"]["uri"].as_str()?;
        let before = self.open_file(uri).map(|f| f.doc.version);
        self.dispatch(method, params).ok()?;
        let after = self.open_file(uri).map(|f| f.doc.version);
        if before == after && method != "textDocument/didOpen" {
            return None;
        }
        let diagnostics = if after.is_some() {
            self.dispatch("textDocument/diagnostic", params).ok()?["items"].take()
        } else {
            json!([])
        };
        let mut params = json!({"uri":uri,"diagnostics":diagnostics});
        if versioned {
            params["version"] = after.or(before)?.into();
        }
        Some(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":params}))
    }
}
#[derive(Default)]
pub struct AnalysisHost {
    memo: AnalysisCache,
    cancellation: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    macros: ExpansionState,
    programs: Programs,
    workspace: Workspace,
}

#[derive(Debug)]
pub enum SelectionError {
    UnknownRoot,
    UnknownEntry,
}

impl AnalysisHost {
    pub fn set_cancellation(&mut self, check: Option<Box<dyn Fn() -> bool + Send + Sync>>) {
        self.cancellation = check
    }
    pub fn open_file(&self, uri: &str) -> Option<&OpenFile> {
        self.workspace.open.get(uri)
    }
    pub fn ready(&self) -> bool {
        self.workspace.index_state == IndexState::Ready
    }
    pub fn configure(
        &mut self,
        projects: Vec<Project>,
        target: crate::target::Target,
        windows_files: bool,
    ) {
        self.invalidate(ChangeSet::Target(None));
        self.programs.projects = projects;
        self.programs.default_target = target;
        self.workspace.windows_files = windows_files;
    }
    pub fn select_program(&mut self, root: &str, name: &str) -> Result<(), SelectionError> {
        let project = self
            .programs
            .projects
            .iter_mut()
            .find(|p| p.root == root)
            .ok_or(SelectionError::UnknownRoot)?;
        project.select(name).ok_or(SelectionError::UnknownEntry)?;
        self.invalidate(ChangeSet::Target(Some(root)));
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_versions(&self) -> impl Iterator<Item = (&str, i64)> {
        self.workspace
            .open
            .iter()
            .map(|(uri, file)| (uri.as_str(), file.doc.version))
    }

    // Binary snapshots are host-owned. Never deserialize them from LSP requests.
    pub fn load_sdk_cache(&mut self, bytes: &[u8]) {
        self.workspace.sdk_cache = Some(IndexCache::load(bytes));
    }

    pub fn finish_sdk_cache(&mut self) -> Option<Vec<u8>> {
        self.workspace.sdk_cache.take()?.finish()
    }

    pub fn load_project_cache(&mut self, bytes: &[u8]) {
        self.workspace.project_cache = Some(IndexCache::load(bytes));
    }

    pub fn finish_project_cache(&mut self) -> Option<Vec<u8>> {
        self.workspace.project_cache.take()?.finish()
    }

    pub fn discard_index_caches(&mut self) {
        self.workspace.sdk_cache = None;
        self.workspace.project_cache = None;
    }

    pub fn begin_indexing(&mut self) {
        if self.workspace.index_state != IndexState::Scanning {
            self.invalidate(ChangeSet::Indexing);
        }
        self.workspace.index_state = IndexState::Scanning;
    }

    pub fn finish_indexing(&mut self, complete: bool) {
        if self.workspace.index_state == IndexState::Scanning {
            self.invalidate(ChangeSet::Indexing);
        }
        self.workspace.index_state = if complete {
            IndexState::Ready
        } else {
            IndexState::Incomplete
        };
    }

    pub fn cancelled(&self) -> bool {
        self.cancellation.as_ref().is_some_and(|check| check())
    }

    fn snapshot(&self) -> Snapshot<'_> {
        Snapshot {
            open: &self.workspace.open,
            disk: &self.workspace.disk,
            sources: &self.workspace.sources,
            spellings: &self.workspace.spellings,
            projects: &self.programs.projects,
            stdlib_root: self.workspace.stdlib_root.as_deref(),
        }
    }

    pub(crate) fn is_template(&self, uri: &str) -> bool {
        self.snapshot().is_template(uri)
    }

    fn parse_as_template(&self, uri: &str, language: Option<&str>, text: &str) -> bool {
        if uri.ends_with(".ecr") || matches!(language, Some("html.ecr" | "ecr")) {
            return true;
        }
        // Editors can explicitly open a linked template as Crystal. Avoid
        // treating markup inside a Crystal string as a template instead.
        if uri.ends_with(".cr") || !text.contains("<%") {
            return false;
        }
        let path = percent_encoding::percent_decode_str(uri).decode_utf8_lossy();
        self.program_files(uri, true, &mut SearchGraphs::default())
            .into_iter()
            .any(|(source, index)| {
                index
                    .templates
                    .iter()
                    .any(|site| site.direct(source, &path))
            })
    }

    pub(crate) fn index(&self, uri: &str) -> Option<&Index> {
        self.indexed(uri).map(|(_, index)| index)
    }

    /// First path components to prioritize in the SDK walk. Names are
    /// hints only and must never be opened as paths.
    pub fn sdk_imports(&self) -> HashSet<String> {
        self.workspace
            .open
            .keys()
            .chain(self.workspace.disk.keys())
            .filter(|uri| {
                !self
                    .workspace
                    .stdlib_root
                    .as_ref()
                    .is_some_and(|root| uri.starts_with(root))
            })
            .filter_map(|uri| {
                Some(
                    self.index(uri)?
                        .imports_for(Project::find(&self.programs.projects, uri)),
                )
            })
            .flatten()
            .filter(|name| !name.starts_with('.'))
            .filter_map(|name| name.split('/').next().map(str::to_owned))
            .collect()
    }

    fn sdk_files(&self, uri: &str, root: &str) -> Scope<'_> {
        // An explicit require of a prelude dependency must not reorder
        // the SDK or re-expand it on every switch between standalone files.
        // Preserve the order of optional libraries outside the prelude.
        let (files, prelude) = self.program_and_prelude(uri, &mut SearchGraphs::default(), None);
        Self::sdk_scope(root, files, prelude)
    }

    fn sdk_scope<'a>(root: &str, mut files: Scope<'a>, mut prelude: Scope<'a>) -> Scope<'a> {
        prelude.retain(|(path, _)| path.starts_with(root));
        let implicit: HashSet<_> = prelude.iter().map(|(path, _)| *path).collect();
        files.retain(|(path, _)| path.starts_with(root) && !implicit.contains(path));
        files.extend(prelude);
        files
    }

    pub fn target(&self, uri: &str) -> &crate::target::Target {
        Project::find(&self.programs.projects, uri)
            .map_or(&self.programs.default_target, |p| &p.program().target)
    }

    // The optional native reflection host must use the same selection as
    // analysis. Its installed compiler cannot impersonate a pinned version.
    pub fn reflection_inputs(&self, root_uri: &str) -> Option<(Option<&str>, &[String])> {
        let root = root_uri.trim_end_matches('/');
        let p = self
            .programs
            .projects
            .iter()
            .find(|p| p.root.trim_end_matches('/') == root)?
            .program();
        if p.target.crystal_version.is_some() {
            return None;
        }
        Some((p.entries.first()?.strip_prefix("./"), &p.target.flags))
    }

    pub(crate) fn analysis<'a>(&'a self, uri: &'a str, doc: &'a Document) -> Ctx<'a> {
        let files = {
            let _graph = profile::span("graph");
            self.reachable(uri)
        };
        self.analysis_in(uri, doc, files, false)
    }

    pub(crate) fn analysis_in<'a>(
        &'a self,
        uri: &'a str,
        doc: &'a Document,
        files: Scope<'a>,
        renaming: bool,
    ) -> Ctx<'a> {
        let _setup = profile::span("setup");
        let mut analysis = Ctx::new(uri, doc, files, self.target(uri));
        if let Some(check) = &self.cancellation {
            analysis.cancelled = &**check;
        }
        analysis.use_program(&self.macros.live);
        analysis.prepare_request(
            &self.snapshot(),
            self.inputs_for(uri),
            &self.macros.macro_api,
            renaming,
        );
        analysis
    }

    // Lookup uses the first require of each file. Reversing that order
    // visits shared dependencies too late for some consumers. Schedule
    // expansion on DFS exit, leaving declaration and lookup IDs intact.
    fn macro_order(&self, uri: &str, files: &Scope<'_>, cached: Option<&str>) -> Vec<usize> {
        let project = Project::find(&self.programs.projects, uri);
        let mut unseen: HashMap<_, _> = files
            .iter()
            .enumerate()
            .filter(|(_, (path, _))| !cached.is_some_and(|root| path.starts_with(root)))
            .map(|(i, &(path, _))| (path, i))
            .collect();
        let mut order = Vec::with_capacity(unseen.len());
        let mut pending = Vec::new();
        for root in (0..files.len()).rev() {
            pending.push((root, false));
            while let Some((i, exit)) = pending.pop() {
                if exit {
                    order.push(i);
                    continue;
                }
                let (path, index) = files[i];
                if unseen.remove(path).is_none() {
                    continue;
                }
                pending.push((i, true));
                let selected = self.input_imports(path, index);
                for name in selected
                    .as_deref()
                    .unwrap_or_else(|| index.imports_for(project))
                {
                    for dep in self.project_imports(path, name, project) {
                        if let Some(&child) = unseen.get(dep.as_str()) {
                            pending.push((child, false));
                        }
                    }
                }
            }
        }
        order
    }

    fn live_files(&self, uri: &str) -> Option<Scope<'_>> {
        let _check = profile::span("graph");
        let files = self.reachable(uri);
        self.macros
            .live
            .matches(&files, self.target(uri))
            .then_some(files)
    }

    fn prepare_live(&mut self, uri: &str) -> Result<(), AnalysisError> {
        if self.live_files(uri).is_none() {
            self.rebuild_live(uri)?;
        }
        Ok(())
    }

    fn interrupted(&mut self, cache: Option<IndexCache>) -> Result<(), AnalysisError> {
        profile::expansion("cancelled", "rebuild");
        // Retry from complete entries only. In particular a startup retry
        // must validate the SDK key again before loading the project graph.
        if cache.is_some() {
            self.macros.sdk = Default::default();
            self.programs.graph_cache = cache;
        }
        self.invalidate(ChangeSet::Scope);
        Err(AnalysisError::Cancelled)
    }

    fn rebuild_live(&mut self, uri: &str) -> Result<(), AnalysisError> {
        let target = Project::find(&self.programs.projects, uri)
            .map_or(&self.programs.default_target, |p| &p.program().target);
        // A partial scan can answer queries, but cannot attest to a graph.
        let mut cache = if self.workspace.index_state == IndexState::Ready {
            self.programs.graph_cache.take()
        } else {
            None
        };
        let mut previous_live = std::mem::take(&mut self.macros.live);
        // SDK declarations depend only on SDK inputs and target flags.
        // An ordinary keystroke should never re-expand the entire prelude.
        let sdk = self.workspace.stdlib_root.as_deref();
        let sdk_span = profile::span("sdk");
        let mut sdk_key = sdk.is_none().then_some(0);
        // While the SDK is arriving, its require graph can change in
        // every batch. Expand it only once the scan has settled.
        if let Some(root) = sdk
            && self.workspace.index_state != IndexState::Scanning
            && !self.macros.sdk.matches(&self.sdk_files(uri, root), target)
        {
            // Some alternates borrow this SDK instead of keeping their own.
            self.programs.alternates.get_mut().unwrap().clear();
            let mut outgoing = std::mem::take(&mut self.macros.sdk);
            let mut previous = self.macros.previous_sdk.take();
            let files = self.sdk_files(uri, root);
            if let Some(saved) = previous
                .take_if(|saved| saved.edit.is_none() && saved.graph.matches(&files, target))
            {
                self.macros.sdk = saved.graph;
            } else {
                let order = self.macro_order(uri, &files, None);
                sdk_key = cache
                    .as_ref()
                    .and_then(|_| self.graph_key(uri, &files, &order, None));
                let Some(graph) = self.cached_expansion(
                    cache.as_mut().zip(sdk_key),
                    &mut outgoing,
                    &files,
                    target,
                    None,
                    order,
                ) else {
                    self.macros.previous_sdk = previous;
                    self.macros.sdk = outgoing;
                    self.macros.live = previous_live;
                    return self.interrupted(cache);
                };
                // Prefer the larger entrypoint graph through a sequence of
                // detached files. Retire it only after a successful rebuild.
                if outgoing.file_count() > files.len()
                    && previous
                        .as_ref()
                        .is_none_or(|saved| outgoing.file_count() > saved.graph.file_count())
                {
                    previous = Some(Box::new(PreviousSdk {
                        graph: std::mem::take(&mut outgoing),
                        edit: None,
                    }));
                }
                self.macros.sdk = graph;
                self.macros.previous_sdk = previous;
            }
            // A previous project must never be paired with a different SDK
            // if its replacement is cancelled.
            previous_live = Default::default();
        }
        drop(sdk_span);
        let _macros = profile::span("macros");
        let displaced = self.macros.displaced_live.take();
        let files = self.reachable(uri);
        // After an edit displaced the graph, only what the expansions now
        // generate differently can change other results.
        let compare = displaced.filter(|old| old.matches(&files, target));
        let paths: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let order = self.macro_order(uri, &files, sdk);
        let key = cache
            .as_ref()
            .and_then(|_| self.graph_key(uri, &files, &order, Some(sdk_key?)));
        let Some(graph) = self.cached_expansion(
            cache.as_mut().zip(key),
            &mut previous_live,
            &files,
            target,
            self.inputs_for(uri),
            order,
        ) else {
            self.macros.displaced_live = compare;
            self.macros.live = previous_live;
            return self.interrupted(cache);
        };
        self.macros.live = graph;
        if let Some(cache) = cache {
            *self.programs.graph_snapshot.get_mut().unwrap() = Some(graph_cache::GraphSnapshot {
                cache,
                remaining: discovery::ALTERNATE_LIMIT,
            });
        }
        let changes = compare.map(|old| {
            use microlite_index::observable::Changes;
            let mut changes = Changes::None;
            for path in &paths {
                let next = match (old.get(path), self.macros.live.get(path)) {
                    (None, None) => Changes::None,
                    (Some((_, a)), Some((_, b))) => a.observable_changes(b),
                    _ => Changes::All,
                };
                changes = match (changes, next) {
                    (Changes::All, _) | (_, Changes::All) => Changes::All,
                    (Changes::None, other) | (other, Changes::None) => other,
                    (Changes::Members(mut a), Changes::Members(b)) => {
                        a.extend(b);
                        Changes::Members(a)
                    }
                };
            }
            changes
        });
        match changes {
            Some(changes) => self.invalidate(ChangeSet::Rebuilt(changes)),
            None => self.invalidate(ChangeSet::Scope),
        }
        Ok(())
    }

    fn indexed(&self, path: &str) -> Option<(&str, &Index)> {
        if let Some(pair) = self
            .macros
            .live
            .get(path)
            .or_else(|| self.macros.sdk.get(path))
        {
            return Some(pair);
        }
        self.base_index(path)
    }

    fn base_index(&self, path: &str) -> Option<(&str, &Index)> {
        if let Some(pair) = self.expanded_index(path) {
            return Some(pair);
        }
        self.workspace.index(path)
    }

    // Unsupported load paths can reopen any type. Literal alternatives
    // behind an unknown guard only veto the owners they could change.
    fn method_evidence<'a>(
        &'a self,
        uri: &str,
        files: &Scope<'a>,
        live: &'a crate::macros::Live,
        sdk: &'a crate::macros::Live,
    ) -> Option<MethodEvidence<'a>> {
        if !live.complete_for("") || !sdk.complete_for("") {
            return None;
        }
        let project = Project::find(&self.programs.projects, uri);
        let target = self.target(uri);
        target.arch?;
        target.os?;
        let mut alternatives = Vec::new();
        let mut seen: HashSet<_> = files.iter().map(|(path, _)| *path).collect();
        // Walk potential dependencies independently. Don't let an optional
        // file initiate input requests, change lookup or select just one arm.
        let mut pending: Vec<_> = files.iter().rev().map(|&f| (f, false)).collect();
        while let Some(((path, index), optional)) = pending.pop() {
            if index.incomplete || index.skipped(project) {
                return None;
            }
            let imports = if optional {
                // A new macro could change any existing invocation.
                if index.declarations.iter().any(|d| d.macro_scope.is_some()) {
                    return None;
                }
                index.imports_for(project)
            } else {
                // Definite imports are already present in the program.
                &[]
            };
            for name in imports.iter().chain(index.possible_imports(project)?) {
                let paths = self.project_imports(path, name, project);
                if paths.is_empty() {
                    return None;
                }
                for root in paths {
                    let file = self.indexed(&root)?;
                    if seen.insert(file.0) && !file.1.skipped(project) {
                        alternatives.push(file);
                        pending.push((file, true));
                    }
                }
            }
        }
        Some(MethodEvidence {
            live,
            sdk,
            possible: live.possible(sdk, files, &alternatives)?,
        })
    }

    fn input_imports(&self, uri: &str, index: &Index) -> Option<Vec<String>> {
        if index.uncertain_requires.is_empty() {
            return None;
        }
        let inputs = self.inputs_for(uri)?;
        let open = self.workspace.open.get(uri);
        let text = open
            .map(|f| &f.doc.text)
            .or_else(|| self.workspace.sources.get(uri).map(|s| &s.text))?;
        if !text.contains("file_exists?") && !text.contains("read_file") {
            return None;
        }
        let closed;
        let doc = if let Some(file) = open {
            &file.doc
        } else {
            closed = Document::new(&mut crate::parser(), text.clone(), 0);
            &closed
        };
        Some(crate::project::input_imports(self.target(uri), doc, inputs))
    }

    fn graph<'a>(
        &'a self,
        root: &str,
        project: Option<&'a Project>,
        cache: &mut SearchGraphs<'a>,
    ) -> Scope<'a> {
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        let mut pending: Vec<_> = if root.ends_with('/')
            && let Some(graph) = project.and_then(|p| self.discovery_for(p))
        {
            graph
                .suite(root)
                .rev()
                .filter_map(|path| self.indexed(path))
                .collect()
        } else {
            self.indexed(root).into_iter().collect()
        };
        while let Some((uri, index)) = pending.pop() {
            if !seen.insert(uri) || (uri != root && index.skipped(project)) {
                continue;
            }
            let key = (project.map_or("", |p| p.root.as_str()), uri);
            let (imports, incomplete) = cache.edges.entry(key).or_insert_with(|| {
                let mut files = Vec::new();
                let mut gap = false;
                let selected = self.input_imports(uri, index);
                for path in selected
                    .as_deref()
                    .unwrap_or_else(|| index.imports_for(project))
                {
                    let paths = self.project_imports(uri, path, project);
                    gap |= paths.is_empty();
                    for path in paths {
                        if let Some(file) = self.indexed(&path) {
                            files.push(file);
                        } else {
                            gap = true;
                        }
                    }
                }
                (files, gap)
            });
            cache.incomplete |= *incomplete;
            pending.extend(imports.iter().rev().copied());
            files.push((uri, index));
        }
        files
    }

    fn shared_graph<'a>(
        &'a self,
        root: String,
        project: Option<&'a Project>,
        cache: &mut SearchGraphs<'a>,
    ) -> Scope<'a> {
        let key = (project.map_or("", |p| p.root.as_str()), root);
        if let Some(files) = cache.roots.get(&key) {
            return files.clone();
        }
        // One or two roots per project in the common case. Compare borrowed
        // keys on hits and compute outside the lock for native search workers.
        let matches = |m: &GraphMemo| m.key.0 == key.0 && m.key.1 == key.1;
        let cached = self
            .programs
            .graphs
            .lock()
            .unwrap()
            .iter()
            .find(|m| matches(m))
            .map(|memo| {
                let entry = &memo.value;
                cache.incomplete |= entry.incomplete;
                let files: Scope = entry
                    .paths
                    .iter()
                    .filter_map(|name| self.indexed(name))
                    .collect();
                cache.incomplete |= files.len() != entry.paths.len();
                files
            });
        let files = cached.unwrap_or_else(|| {
            let prior = std::mem::take(&mut cache.incomplete);
            let files = self.graph(&key.1, project, cache);
            let mut graphs = self.programs.graphs.lock().unwrap();
            if !graphs.iter().any(matches) {
                if graphs.len() >= 32 {
                    graphs.remove(0);
                }
                graphs.push(self.memo.revisions.memo(
                    (key.0.to_owned(), key.1.clone()),
                    CachedGraph {
                        paths: files.iter().map(|(path, _)| (*path).to_owned()).collect(),
                        incomplete: cache.incomplete,
                    },
                ));
            }
            cache.incomplete |= prior;
            files
        });
        cache.roots.insert(key, files.clone());
        files
    }

    pub(crate) fn reachable(&self, uri: &str) -> Scope<'_> {
        self.reachable_in(uri, &mut SearchGraphs::default())
    }

    fn program_files<'a>(
        &'a self,
        uri: &str,
        implicit_member: bool,
        cache: &mut SearchGraphs<'a>,
    ) -> Scope<'a> {
        // A leaf file such as a view can use siblings imported by its program.
        // Never merge a different target just because it shares the workspace.
        let project = Project::find(&self.programs.projects, uri);
        if let Some(project) = project {
            if !implicit_member && let Some(root) = self.program_roots(uri).first() {
                return self.shared_graph(root.clone(), Some(project), cache);
            }
            let entries = &project.program().entries;
            // An invalid configuration leaves the selected target unknown.
            cache.incomplete |= entries.is_empty();
            for entry in entries.iter().chain(&project.library) {
                let root = if entry.starts_with("./") {
                    self.imports(&project.root, entry)
                        .into_iter()
                        .next()
                        .filter(|uri| uri.starts_with(&project.root))
                } else {
                    self.index(entry).map(|_| entry.clone())
                };
                let Some(root) = root else { continue };
                let prior = cache.incomplete;
                let files = self.shared_graph(root, Some(project), cache);
                if implicit_member || files.iter().any(|(path, _)| *path == uri) {
                    return files;
                }
                // Missing imports in an unrelated program do not affect this one.
                cache.incomplete = prior;
            }
        }
        // A standalone Crystal file is its own root. SDK fragments can
        // depend on other files loaded only by their importing program.
        cache.incomplete |= self
            .workspace
            .stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root));
        self.graph(uri, project, cache)
    }

    pub(crate) fn reachable_in<'a>(&'a self, uri: &str, cache: &mut SearchGraphs<'a>) -> Scope<'a> {
        let (files, prelude) = self.program_and_prelude(uri, cache, None);
        Self::with_prelude(files, prelude)
    }

    fn with_prelude<'a>(mut files: Scope<'a>, prelude: Scope<'a>) -> Scope<'a> {
        if !prelude.is_empty() {
            let mut seen: HashSet<_> = files.iter().map(|(uri, _)| *uri).collect();
            files.extend(prelude.into_iter().filter(|(uri, _)| seen.insert(*uri)));
        }
        files
    }

    fn program_and_prelude<'a>(
        &'a self,
        uri: &str,
        cache: &mut SearchGraphs<'a>,
        selected: Option<&str>,
    ) -> (Scope<'a>, Scope<'a>) {
        let template = self.is_template(uri);
        let project = Project::find(&self.programs.projects, uri);
        let prelude = self.workspace.stdlib_root.as_ref().and_then(|root| {
            let path = format!("{root}prelude.cr");
            self.index(&path)?;
            Some(self.shared_graph(path, project, cache))
        });
        // A project can provide its own SDK. Files imported only by its
        // prelude belong to the same program as explicit imports. Starting
        // at each such leaf would reorder the graph and invalidate macros.
        cache.incomplete |= prelude.is_none();
        let in_prelude = project
            .zip(self.workspace.stdlib_root.as_ref())
            .is_some_and(|(p, root)| root.starts_with(&p.root) && uri.starts_with(root))
            && prelude
                .as_ref()
                .is_some_and(|files| files.iter().any(|(path, _)| *path == uri));
        let mut files = match selected {
            Some(root) => self.shared_graph(root.to_owned(), project, cache),
            None => self.program_files(uri, template || in_prelude, cache),
        };
        // ECR templates are embedded by macros, outside the require graph.
        // Include their own declarations and explicit relative imports too.
        if template && !files.iter().any(|(path, _)| *path == uri) {
            let mut local = self.graph(uri, project, cache);
            local.extend(files);
            let mut seen = HashSet::new();
            local.retain(|(path, _)| seen.insert(*path));
            files = local;
        }
        // The SDK is a search path, not an implicit require of every
        // optional library, compiler tool and platform implementation.
        let mut implicit = prelude.unwrap_or_else(|| {
            // Small SDK fixtures and incomplete installations can lack a prelude.
            let Some(root) = &self.workspace.stdlib_root else {
                return Vec::new();
            };
            include_str!("../../../stdlib.txt")
                .lines()
                .filter_map(|name| self.indexed(&format!("{root}{name}")))
                .collect()
        });
        implicit.retain(|(_, index)| !index.skipped(project));
        (files, implicit)
    }
}

#[cfg(test)]
impl AnalysisHost {
    fn setup(&mut self, params: Value) {
        self.configure(
            Project::folders(&params),
            crate::target::Target::detect(&params, vec![], None),
            cfg!(windows),
        )
    }
    fn test_open(&mut self, uri: &str, version: i64, text: &str) {
        self.apply_change(DocumentChange::Open {
            uri,
            version,
            text,
            language: None,
        })
        .unwrap();
    }
    fn change_text(&mut self, uri: &str, version: i64, text: &str) {
        self.apply_change(DocumentChange::Replace {
            uri,
            version,
            text: Some(text),
        })
        .unwrap();
    }
    fn test_query(&mut self, uri: &str, line: usize, character: usize, method: Query) -> Answer {
        let start = crate::document::Position { line, character };
        self.query(Editor {
            range: Range {
                uri,
                span: crate::document::Span { start, end: start },
            },
            method,
            compact_unknowns: Some(true),
        })
        .unwrap()
    }
}
#[cfg(test)]
mod expression_cache;
