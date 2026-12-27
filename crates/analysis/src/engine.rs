mod carry;
mod discovery;
mod expansions;
mod graph_cache;
mod host;
pub use host::*;
mod inputs;
#[cfg(not(target_arch = "wasm32"))]
pub mod inspection;
mod pool;
pub mod profile;
mod queries;
pub use queries::{Answer, Editor, Query, Range};
mod references;
mod requires;
mod revisions;
use microlite_syntax::ecr::Format;
use revisions::{ChangeSet, Memo, Revisions, TypeMemo, TypeMemos};
mod search;
pub use references::{FileEdits, Rename};
mod sync;
mod view;
use crate::occurrences::{Source, Spellings};
use crate::world::{DiskIndex, MethodEvidence, OpenFile, Scope, SearchGraphs, Snapshot};
use crate::{
    analysis::Ctx,
    document::Document,
    index::{Index, cache::IndexCache},
    project::{Project, ProjectImports},
};
#[cfg(test)]
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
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
    graph: std::sync::Arc<crate::macros::Live>,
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
    references: VecDeque<references::CachedReferences>,
    revisions: Revisions,
}

#[derive(Default)]
struct ExpansionState {
    inputs: Mutex<inputs::Cache>,
    expansions: expansions::Expansions,
    live: crate::macros::Live,
    program: pool::ProgramId,
    root: Option<pool::Root>,
    live_uri: Option<String>,
    // A graph an edit displaced, kept to compare with its rebuild.
    displaced_live: Option<Box<crate::macros::Live>>,
    // Shared with every parked program that uses the same SDK files.
    sdk: std::sync::Arc<crate::macros::Live>,
    previous_sdk: Option<Box<PreviousSdk>>,
    macro_api: crate::analysis::macro_api::MacroApi,
}

struct Programs {
    graph_cache: Option<IndexCache>,
    graph_snapshot: Mutex<Option<graph_cache::GraphSnapshot>>,
    // Only project entrypoints and SDK preludes are shared. Keep URIs, never
    // borrowed or stale indexes. A leaf file's own graph is short lived.
    graphs: Mutex<Vec<GraphMemo>>,
    pool: Mutex<pool::Pool>,
    next_id: pool::ProgramId,
    discovery: HashMap<String, OnceLock<Box<discovery::Discovery>>>,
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
            pool: Mutex::default(),
            next_id: Default::default(),
            discovery: HashMap::new(),
            projects: vec![],
            shard_roots: HashSet::new(),
            default_target: crate::target::Target::host_defaults(),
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
    disk: BTreeMap<String, DiskIndex>,
    sdk_config: Option<std::sync::Arc<(Vec<Project>, crate::target::Target)>>,
    stdlib_root: Option<String>,
    open: BTreeMap<String, OpenFile>,
}

impl Workspace {
    fn matches_disk(&self, uri: &str, doc: &Document) -> bool {
        self.sources
            .get(uri)
            .is_some_and(|s| s.format == doc.format() && s.text == doc.text)
    }

    fn index(&self, path: &str) -> Option<(&str, &Index)> {
        self.open
            .get_key_value(path)
            .map(|(uri, file)| (uri.as_str(), &file.index))
            .or_else(|| {
                self.disk
                    .get_key_value(path)
                    .map(|(uri, index)| (uri.as_str(), &**index))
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
            sdk_config: None,
            stdlib_root: None,
            open: BTreeMap::new(),
        }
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
        self.programs.discovery = projects
            .iter()
            .map(|p| (p.root.clone(), OnceLock::new()))
            .collect();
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

    pub fn sdk_cache_ready(&self) -> bool {
        self.workspace.sdk_cache.is_some()
            && self.workspace.index_state == IndexState::Ready
            && self.programs.graph_cache.is_none()
    }

    pub fn defer_sdk(&mut self) {
        self.workspace.sdk_config = Some(std::sync::Arc::new((
            self.programs.projects.clone(),
            self.programs.default_target.clone(),
        )));
    }

    pub fn finish_sdk_cache(&mut self) -> Option<Vec<u8>> {
        self.take_sdk_cache()?.encode()
    }

    pub fn take_sdk_cache(&mut self) -> Option<IndexCache> {
        let mut cache = self.workspace.sdk_cache.take()?;
        for entry in self.workspace.disk.values() {
            if let DiskIndex::Deferred(lazy) = entry
                && let Some((index, Some(key))) = std::sync::LazyLock::get(lazy)
            {
                cache.record(*key, index, &());
            }
        }
        cache.into_changed()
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
        self.workspace.sdk_config = None;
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

    fn source_format(&self, uri: &str, language: Option<&str>, text: &str) -> Format {
        // The suffix wins, since editors often map .jbuilder to Crystal.
        if uri.ends_with(".jbuilder") || language == Some("jbuilder") {
            return Format::Jbuilder;
        }
        if uri.ends_with(".ecr") || matches!(language, Some("html.ecr" | "ecr")) {
            return Format::Ecr;
        }
        // Editors can explicitly open a linked template as Crystal. Avoid
        // treating markup inside a Crystal string as a template instead.
        if uri.ends_with(".cr") || !text.contains("<%") {
            return Format::Crystal;
        }
        let path = percent_encoding::percent_decode_str(uri).decode_utf8_lossy();
        let rendered = self
            .program_files(uri, true, &mut SearchGraphs::default())
            .into_iter()
            .any(|(source, index)| {
                index
                    .templates
                    .iter()
                    .any(|site| site.direct(source, &path))
            });
        if rendered {
            Format::Ecr
        } else {
            Format::Crystal
        }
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
        self.analysis_in(uri, doc, files, &self.macros.live, false)
    }

    pub(crate) fn analysis_in<'a>(
        &'a self,
        uri: &'a str,
        doc: &'a Document,
        files: Scope<'a>,
        live: &'a crate::macros::Live,
        renaming: bool,
    ) -> Ctx<'a> {
        let _setup = profile::span("setup");
        let mut analysis = Ctx::new(uri, doc, files, self.target(uri));
        if let Some(check) = &self.cancellation {
            analysis.cancelled = &**check;
        }
        // Owner positions are relative to this program's require order.
        // Alternate programs already built their own table during expansion.
        // For templates this also enables the open document's host cache,
        // whose captures belong only to the preferred program.
        if doc.template.is_none() || std::ptr::eq(live, &self.macros.live) {
            analysis.use_program(live);
        }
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
    // Like Crystal, load the prelude first and then follow each file's
    // requires in source order. A file can use macros from an earlier
    // sibling import without requiring it again.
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
        let sdk = self.workspace.stdlib_root.as_deref();
        let prelude = sdk.map(|root| format!("{root}prelude.cr"));
        let mut roots: Vec<_> = (0..files.len()).collect();
        roots.sort_by_key(|&i| {
            let path = files[i].0;
            if prelude.as_deref() == Some(path) {
                0
            } else if sdk.is_some_and(|root| path.starts_with(root)) {
                1
            } else if self.is_template(path) {
                3
            } else {
                2
            }
        });
        for root in roots {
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
                let first = pending.len();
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
                pending[first..].reverse();
            }
        }
        order
    }

    fn live_files(&self, uri: &str) -> Option<Scope<'_>> {
        let _check = profile::span("graph");
        // Only this document selected the live graph. A sibling can have
        // another preferred root even when the graph contains both files.
        // Resolve current indexes afresh, including edits retained by Live.
        let live = &self.macros.live;
        if self.macros.live_uri.as_deref() == Some(uri) && live.file_count() != 0 {
            return live.paths().map(|path| self.indexed(path)).collect();
        }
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
        self.invalidate(ChangeSet::Switched);
        Err(AnalysisError::Cancelled)
    }

    // The discovered root whose program is exactly these files. Templates
    // and prelude members add or reorder files, so they have none.
    fn root_of(&self, uri: &str, files: &Scope<'_>) -> Option<pool::Root> {
        let project = Project::find(&self.programs.projects, uri)?;
        let root = self.program_roots(uri).into_iter().next()?;
        let mut graphs = SearchGraphs::default();
        let (own, prelude) = self.program_and_prelude(uri, &mut graphs, Some(&root));
        Self::with_prelude(own, prelude)
            .iter()
            .map(|f| f.0)
            .eq(files.iter().map(|f| f.0))
            .then(|| (project.root.clone(), root))
    }

    // Keep the active program for the next switch back to it. An edited
    // graph awaiting its rebuild has no files and stays where it is.
    fn park(&mut self) {
        if self.workspace.index_state == IndexState::Scanning || self.macros.live.file_count() == 0
        {
            return;
        }
        let program = pool::Expanded {
            id: Some(self.macros.program),
            root: self.macros.root.take(),
            live: std::mem::take(&mut self.macros.live),
            sdk: self.macros.sdk.clone(),
            complete: true,
        };
        self.macros.program = self.programs.next_id.next();
        self.macros.live_uri = None;
        self.programs.pool.get_mut().unwrap().insert(
            std::sync::Arc::new(program),
            &self.macros.live,
            &self.macros.sdk,
        );
    }

    fn unpark(&mut self, uri: &str) -> bool {
        if self.workspace.index_state == IndexState::Scanning {
            return false;
        }
        let target = self.target(uri);
        let files = self.reachable(uri);
        let sdk = self
            .workspace
            .stdlib_root
            .as_deref()
            .map(|root| self.sdk_files(uri, root));
        let found = self.programs.pool.lock().unwrap().activate(|p| {
            p.live.matches(&files, target)
                && sdk.as_ref().is_none_or(|sdk| p.sdk.matches(sdk, target))
        });
        let Some(program) = found else { return false };
        profile::expansion("activated", files.first().map_or("", |f| f.0));
        self.macros.program = match program.id {
            Some(id) => id,
            None => self.programs.next_id.next(),
        };
        self.macros.root = program.root;
        self.macros.live = program.live;
        self.macros.sdk = program.sdk;
        self.macros.displaced_live = None;
        self.invalidate(ChangeSet::Switched);
        self.macros.live_uri = Some(uri.to_owned());
        true
    }

    fn rebuild_live(&mut self, uri: &str) -> Result<(), AnalysisError> {
        self.park();
        if self.unpark(uri) {
            return Ok(());
        }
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
            let mut outgoing = std::mem::take(&mut self.macros.sdk);
            let mut previous = self.macros.previous_sdk.take();
            let files = self.sdk_files(uri, root);
            if let Some(saved) = previous
                .take_if(|saved| saved.edit.is_none() && saved.graph.matches(&files, target))
            {
                self.macros.sdk = saved.graph;
            } else if let Some(shared) = self
                .programs
                .pool
                .lock()
                .unwrap()
                .sdk(|sdk| sdk.matches(&files, target))
            {
                self.macros.sdk = shared;
                self.macros.previous_sdk = previous;
            } else {
                let order = self.macro_order(uri, &files, None);
                sdk_key = cache
                    .as_ref()
                    .and_then(|_| self.graph_key(uri, &files, &order, None));
                // Only an edited SDK can be replayed, and no parked program
                // survives such an edit. A shared one has nothing to offer.
                let mut unused = Default::default();
                let Some(mut graph) = self.cached_expansion(
                    cache.as_mut().zip(sdk_key),
                    std::sync::Arc::get_mut(&mut outgoing).unwrap_or(&mut unused),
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
                let pool = self.programs.pool.get_mut().unwrap();
                graph.share_among(&pool.iter().map(|p| &*p.sdk).collect::<Vec<_>>());
                self.macros.sdk = std::sync::Arc::new(graph);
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
        let order = self.macro_order(uri, &files, sdk);
        let key = cache
            .as_ref()
            .and_then(|_| self.graph_key(uri, &files, &order, Some(sdk_key?)));
        let Some(mut graph) = self.cached_expansion(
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
        {
            let pool = self.programs.pool.lock().unwrap();
            graph.share_among(&pool.iter().map(|p| &p.live).collect::<Vec<_>>());
        }
        let root = self.root_of(uri, &files);
        self.macros.live = graph;
        self.macros.root = root;
        if let Some(cache) = cache {
            *self.programs.graph_snapshot.get_mut().unwrap() = Some(graph_cache::GraphSnapshot {
                cache,
                remaining: graph_cache::SECONDARY,
            });
        }
        let changes = compare.map(|old| {
            use microlite_index::observable::Changes;
            let mut changes = Changes::None;
            for path in self.macros.live.paths() {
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
            // A different expansion. Types from the last one can't answer it.
            None => {
                self.macros.program = self.programs.next_id.next();
                self.invalidate(ChangeSet::Switched);
            }
        }
        self.macros.live_uri = Some(uri.to_owned());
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

#[cfg(feature = "test-probes")]
impl AnalysisHost {
    pub fn disk_indexes(&self) -> &BTreeMap<String, DiskIndex> {
        &self.workspace.disk
    }
    pub fn reference_cache_empty(&self) -> bool {
        self.memo.references.is_empty()
    }
    pub fn type_cache_empty(&self) -> bool {
        self.memo.types.is_empty()
    }
    pub fn live_file_count(&self) -> usize {
        self.macros.live.file_count()
    }
}
