//! Workspace changes and their effects on derived query data.
use super::*;
use crate::analysis::inference::CachedTypes;
use microlite_index::observable::Changes;

/// Each memo was read against a single immutable snapshot. The newest
/// revision of its inputs is enough to check the entire read set.
pub(super) struct Memo<K, V> {
    pub key: K,
    pub value: V,
    pub at: u64,
}

pub(super) type TypeMemo = Memo<TypeKey, CachedTypes>;

pub(super) struct TypeKey {
    pub uri: String,
    pub program: super::pool::ProgramId,
}

/// Expression types for the most recently analyzed files. Switching between
/// a few files keeps each one's types until a change invalidates them.
/// Each entry is already bounded in size before it is cached.
#[derive(Default)]
pub(super) struct TypeMemos(VecDeque<TypeMemo>);

impl TypeMemos {
    pub(super) const FILES: usize = 8;

    pub(super) fn take(&mut self, uri: &str) -> Option<TypeMemo> {
        let i = self.0.iter().position(|m| m.key.uri == uri)?;
        self.0.remove(i)
    }

    pub(super) fn keep(&mut self, memo: Option<TypeMemo>) {
        if let Some(memo) = memo {
            self.0.retain(|m| m.key.uri != memo.key.uri);
            self.0.push_front(memo);
            self.0.truncate(Self::FILES);
        }
    }

    pub(super) fn get(&self, uri: &str) -> Option<&TypeMemo> {
        self.0.iter().find(|m| m.key.uri == uri)
    }

    #[cfg(any(test, feature = "test-probes"))]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

#[derive(Default)]
struct File {
    tree: u64,
    imports: u64,
}

#[derive(Default)]
pub(super) struct Revisions {
    now: u64,
    files: HashMap<String, File>,
    // Negative lookups, globs, target guards and macro inputs can affect
    // any import, including files absent from an earlier traversal.
    pub(super) membership: u64,
    pub(super) imports: u64,
    // Caller searches, macros and ECR captures can read outside a graph.
    program: u64,
    // Inferred types read only declarations, imports and macro expansions,
    // so an edit that keeps those observably the same keeps them.
    types: u64,
}

impl Revisions {
    pub(super) fn memo<K, V>(&self, key: K, value: V) -> Memo<K, V> {
        Memo {
            key,
            value,
            at: self.now,
        }
    }

    fn tree(&mut self, uri: &str, present: bool) {
        if !present {
            self.files.remove(uri);
        } else if let Some(file) = self.files.get_mut(uri) {
            file.tree = self.now;
        } else {
            self.files.insert(
                uri.to_owned(),
                File {
                    tree: self.now,
                    imports: self.now,
                },
            );
        }
    }
}

/// A single writer applies changes between requests. Native reference workers
/// may share the immutable program, import graphs and host reads during a query.
pub(super) enum ChangeSet<'a> {
    Disk {
        uri: &'a str,
        sdk: bool,
        current: bool,
    },
    Overlay {
        uri: &'a str,
        changed: bool,
    },
    // A displaced live graph was rebuilt for the same files, generating
    // declarations that changed this much.
    Rebuilt(microlite_index::observable::Changes),
    Edit(
        &'a str,
        &'a mut Index,
        Option<(&'a tree_sitter::Tree, usize, &'a str)>,
    ),
    Target(Option<&'a str>),
    Input(Option<&'a str>),
    BeginExpansions(&'a str),
    InstalledExpansions,
    Indexing,
    // Another program became active. Nothing that it reads changed.
    Switched,
}

impl AnalysisHost {
    fn sdk_file(&self, uri: &str) -> bool {
        self.workspace
            .stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root))
    }

    pub(super) fn invalidate(&mut self, change: ChangeSet<'_>) {
        use ChangeSet::*;
        // SDK sources aren't nodes of the workspace graph. While scanning,
        // only their availability for require checks can change. Recompute
        // those at finish_indexing, before rename and diagnostics run.
        let sdk_batch = self.workspace.index_state == IndexState::Scanning
            && matches!(&change, Disk { sdk: true, uri, .. }
                if self.sdk_file(uri) && Project::find(&self.programs.projects, uri).is_none());
        // Edits with new imports or membership displace the live graph.
        // Opening an overlay can also change its language without new imports.
        if !matches!(change, Edit(_, _, Some(_))) {
            self.macros.live_uri = None;
        }
        self.programs.before_change(&change);
        let mut edited = None;
        self.memo.revisions.now += 1;
        match change {
            Disk { uri, sdk, current } => {
                let discarded = !sdk
                    && Project::find(&self.programs.projects, uri)
                        .map(|p| p.root.clone())
                        .is_some_and(|root| self.discard_expansions(&root));
                if !current {
                    self.memo.revisions.tree(
                        uri,
                        self.workspace.disk.contains_key(uri)
                            || self.workspace.open.contains_key(uri),
                    );
                    let inputs = self.macros.inputs.get_mut().unwrap();
                    inputs.changed(uri);
                    inputs.forget(uri);
                    // A new disk file can change which paths are reachable.
                    // prepare_live checks those again before the next query.
                    // Only a replaced input can change an existing expansion
                    // while leaving that path list identical.
                    if (sdk || self.sdk_file(uri)) && self.macros.sdk.contains_file(uri) {
                        self.macros.sdk = Default::default();
                    }
                }
                if !current || discarded {
                    self.reset_program();
                }
            }
            Overlay { uri, changed } => {
                // Even a byte-identical reopen creates a different tree.
                let opening = self.workspace.open.contains_key(uri);
                self.memo
                    .revisions
                    .tree(uri, opening || self.workspace.disk.contains_key(uri));
                if changed {
                    let inputs = self.macros.inputs.get_mut().unwrap();
                    if opening {
                        inputs.changed(uri);
                    } else {
                        inputs.forget(uri);
                    }
                    if self.sdk_file(uri) {
                        self.macros.sdk = Default::default();
                    }
                    self.reset_program();
                }
                if opening || changed {
                    self.refresh_expansions(uri);
                }
            }
            Edit(uri, index, old) => {
                edited = Some(uri);
                self.replace_index(uri, std::mem::take(index), old);
            }
            Target(root) => {
                self.macros.inputs.get_mut().unwrap().reset(root);
                for (uri, file) in &mut self.workspace.open {
                    if root.is_none_or(|root| uri.starts_with(root)) {
                        file.view.take();
                    }
                }
                if let Some(root) = root {
                    self.discard_expansions(root);
                } else {
                    self.macros.expansions = Default::default();
                }
                self.macros.sdk = Default::default();
                self.reset_program();
            }
            Input(root) => {
                if let Some(root) = root {
                    self.discard_expansions(root);
                }
                self.reset_program();
            }
            BeginExpansions(root) => {
                if self.discard_expansions(root) {
                    self.reset_program();
                }
            }
            InstalledExpansions => {
                self.clear_reflected_sdk();
                self.reset_program();
            }
            Indexing => {
                // During a scan only the SDK's source declarations are
                // available. Never reuse expansions or answers across
                // the switch between source and expanded declarations.
                self.macros.sdk = Default::default();
                self.reset_program();
            }
            Switched => self.memo.revisions.program = self.memo.revisions.now,
            Rebuilt(changes) => {
                self.memo.revisions.program = self.memo.revisions.now;
                self.memo.invalidate_types(changes);
            }
        }

        self.memo.evict_stale();
        let (active, pool) = (self.macros.program, self.programs.pool.get_mut().unwrap());
        self.memo.types.0.retain(|m| {
            m.key.program == active || pool.iter().any(|p| p.id == Some(m.key.program))
        });
        let rev = &self.memo.revisions;
        // Reports and template hosts have no complete read set, even when
        // a local body edit lets us keep unrelated reference searches.
        if edited.is_some() || rev.program == rev.now {
            for file in self.workspace.open.values_mut() {
                file.hosts.take();
                file.report.take();
            }
        }
        self.programs.evict_stale(rev, sdk_batch, edited);
    }

    fn reset_program(&mut self) {
        self.memo.revisions.membership = self.memo.revisions.now;
        self.memo.revisions.program = self.memo.revisions.now;
        self.memo.revisions.types = self.memo.revisions.now;
        // A displaced graph is useful only while its dependent memos survive.
        self.macros.displaced_live = None;
        self.macros.previous_sdk = None;
        self.macros.live = Default::default();
        self.programs.pool.get_mut().unwrap().clear();
    }

    /// Tag types with the active program, the only one they can answer for.
    pub(super) fn type_memo(&self, uri: &str, value: CachedTypes) -> TypeMemo {
        self.memo.revisions.memo(
            TypeKey {
                uri: uri.to_owned(),
                program: self.macros.program,
            },
            value,
        )
    }

    /// Leave another program's types in place. They apply again once a
    /// query has made that program active.
    pub(super) fn take_types(&mut self, uri: &str) -> Option<TypeMemo> {
        let active = self.macros.program;
        self.memo
            .types
            .get(uri)
            .is_some_and(|m| m.key.program == active)
            .then(|| self.memo.types.take(uri))?
    }

    fn replace_index(
        &mut self,
        uri: &str,
        next: Index,
        old: Option<(&tree_sitter::Tree, usize, &str)>,
    ) {
        let sdk_file = self.sdk_file(uri);
        if sdk_file {
            // Release every other owner of the SDK before editing it.
            self.programs.pool.get_mut().unwrap().clear();
        }
        let f = self
            .workspace
            .open
            .get_mut(uri)
            .expect("editing an open document");
        let impact = self.macros.replace_index(uri, f, &next, sdk_file);
        self.memo.revisions.edited(uri, &impact);
        let changes = impact.declarations;
        self.programs.refresh_pool(
            uri,
            &f.index,
            &next,
            &self.macros.live,
            impact.shared_inputs,
        );
        // A change confined to one method can reuse other methods' slots
        // only when the declarations they read are unchanged.
        let body = old
            .filter(|_| changes == Changes::None)
            .and_then(|(tree, root, text)| {
                super::carry::BodyEdit::new(tree, text, &f.doc).map(|edit| (edit, root))
            });
        if let Some((edit, old_root)) = &body {
            let new_root = f.doc.tree.root_node().id();
            let carried = self.memo.types.take(uri).and_then(|saved| {
                let keep = edit.reusable()?;
                let value = saved
                    .value
                    .carry(*old_root, new_root, edit.texts(), |id| keep.contains(&id))?;
                Some(self.memo.revisions.memo(saved.key, value))
            });
            // The retained slots now belong to this tree revision and pass
            // the same eviction check as any other current memo.
            self.memo.types.keep(carried);
        }
        // A pending expansion or template capture can affect references
        // without spelling the symbol in the edited method.
        let local = body.filter(|_| {
            !impact.pending
                && f.index.templates.is_empty()
                && next.templates.is_empty()
                && f.index.template_origins.is_empty()
        });
        f.index = next;
        f.view.take();
        if let Some((edit, _)) = local {
            self.memo
                .references
                .retain(|memo| !memo.affected_by(uri, &edit));
        } else {
            self.memo.revisions.program = self.memo.revisions.now;
        }
        self.memo.invalidate_types(changes);
        self.refresh_expansions(uri);
    }
}

// The only classification of a replaced index. Graphs, alternate programs,
// inferred types and reference searches consume different parts of it.
struct EditImpact {
    membership: bool,
    imports: bool,
    shared_inputs: bool,
    pending: bool,
    declarations: Changes,
}

impl ExpansionState {
    fn replace_index(
        &mut self,
        uri: &str,
        f: &mut OpenFile,
        next: &Index,
        sdk_file: bool,
    ) -> EditImpact {
        let previous = self.previous_sdk.take();
        let imports_changed = next.requires != f.index.requires
                || next.project_requires != f.index.project_requires
                || next.uncertain_requires != f.index.uncertain_requires
                // The same pair of literal paths can depend on a
                // different input after editing only the condition.
                || (!next.uncertain_requires.is_empty()
                    && (f.doc.text.contains("read_file") || f.doc.text.contains("file_exists?")))
                || next.skipped_by != f.index.skipped_by;
        let input_changed = self.inputs.get_mut().unwrap().changed(uri);
        let membership = input_changed || next.skipped_by != f.index.skipped_by;
        let _macros = super::profile::span("macros");
        // Whether the live macro graph survives this edit, and whether it
        // still has to be rebuilt and compared.
        let mut kept = false;
        let mut pending = false;
        let mut shared_inputs_changed = imports_changed
            || input_changed
            || self.expansions.affects(uri, &f.index)
            || self.expansions.affects(uri, next);
        if shared_inputs_changed {
            self.live = Default::default();
            if sdk_file {
                self.sdk = Default::default();
            }
        } else if sdk_file
            && let Some(graph) = match std::sync::Arc::get_mut(&mut self.sdk) {
                Some(sdk) => sdk.displaced(uri, &f.index, next),
                None => Some(std::mem::take(&mut self.sdk)).map(|_| Default::default()),
            }
        {
            self.live = Default::default();
            if let Some(mut saved) = previous
                && let Some((path, old)) = &saved.edit
                && path == uri
                && std::sync::Arc::get_mut(&mut saved.graph)
                    .is_some_and(|graph| graph.refresh(uri, old, next))
            {
                self.sdk = saved.graph;
            } else if graph.file_count() > 0 {
                self.previous_sdk = Some(Box::new(PreviousSdk {
                    graph: std::sync::Arc::new(graph),
                    edit: Some((uri.to_owned(), std::mem::take(&mut f.index))),
                }));
            }
        } else {
            // A displaced graph is rebuilt on the next request, which then
            // compares what it generates with what this one did.
            match self.live.displaced(uri, &f.index, next) {
                None => kept = true,
                Some(graph) if graph.file_count() > 0 => {
                    kept = true;
                    pending = true;
                    self.displaced_live = Some(Box::new(graph));
                }
                Some(_) => {}
            }
        }
        if self.live.file_count() == 0 && self.inputs.get_mut().unwrap().forget(uri) {
            shared_inputs_changed = true;
            // A constant reads inputs under its own URI, even when another
            // file expands it. Re-evaluate those callers to renew the watches.
            self.live = Default::default();
        }
        // Other files' types read only what this file declares. Keep them
        // when nothing they can observe changed.
        let forced = !kept || shared_inputs_changed || sdk_file;
        let changes = if forced {
            self.displaced_live = None;
            Changes::All
        } else {
            f.index.observable_changes(next)
        };
        EditImpact {
            membership,
            imports: imports_changed,
            shared_inputs: shared_inputs_changed || sdk_file,
            pending,
            declarations: changes,
        }
    }
}

impl Revisions {
    fn edited(&mut self, uri: &str, impact: &EditImpact) {
        self.tree(uri, true);
        if impact.membership {
            self.membership = self.now;
        } else if impact.imports {
            self.imports = self.now;
            self.files.get_mut(uri).unwrap().imports = self.now;
        }
    }
}

impl Programs {
    fn before_change(&mut self, change: &ChangeSet<'_>) {
        use ChangeSet::*;
        match change {
            // Rebuilding the preferred program preserves independent consumers.
            Switched | Rebuilt(_) => {}
            Edit(..) => {
                self.graph_snapshot.get_mut().unwrap().take();
            }
            // A new tree with identical bytes can still use the disk snapshot.
            Overlay { changed: false, .. } => {}
            Disk { .. }
            | Overlay { changed: true, .. }
            | Target(_)
            | Input(_)
            | BeginExpansions(_)
            | InstalledExpansions
            | Indexing => {
                self.graph_snapshot.get_mut().unwrap().take();
            }
        }
    }

    fn evict_stale(&mut self, rev: &Revisions, sdk_batch: bool, edited: Option<&str>) {
        if rev.membership == rev.now || rev.imports == rev.now {
            if !sdk_batch {
                // Import edges belong to every enclosing project. Membership
                // changes can also affect external lookups and missing paths.
                for (root, slot) in &mut self.discovery {
                    if rev.membership == rev.now || edited.is_none_or(|uri| uri.starts_with(root)) {
                        slot.take();
                    }
                }
            }
            self.graphs.get_mut().unwrap().retain(|m| {
                m.at >= rev.membership
                    && m.value
                        .paths
                        .iter()
                        .all(|path| rev.files.get(path).is_some_and(|file| m.at >= file.imports))
            });
        }
    }
    fn refresh_pool(
        &mut self,
        uri: &str,
        old: &Index,
        next: &Index,
        live: &crate::macros::Live,
        shared_inputs: bool,
    ) {
        let pool = self.pool.get_mut().unwrap();
        if shared_inputs {
            pool.clear();
        } else {
            pool.refresh(uri, old, next, live);
        }
    }
}

impl AnalysisCache {
    fn evict_stale(&mut self) {
        // Evict immediately. A stale entry could otherwise retain the last
        // program's interner until the editor asks another question.
        let rev = &self.revisions;
        self.types.0.retain(|m| {
            m.at >= rev.types
                && rev
                    .files
                    .get(&m.key.uri)
                    .is_some_and(|file| m.at >= file.tree)
        });
        if rev.program == rev.now {
            self.references.retain(|m| m.at >= rev.program);
        }
    }

    fn invalidate_types(&mut self, changes: Changes) {
        match changes {
            Changes::None => {}
            // Only types whose queries looked up one of these members.
            Changes::Members(changed) => self.types.0.retain(|m| {
                let hit = changed.iter().find_map(|(owner, qualified, name)| {
                    m.value
                        .dependency(owner, qualified, name)
                        .map(|why| (qualified.as_str(), why))
                });
                profile::dependency(&m.key.uri, hit);
                hit.is_none()
            }),
            Changes::All => self.revisions.types = self.revisions.now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_paths_retire_only_when_the_last_overlay_closes() {
        let mut server = AnalysisHost::default();
        let uri = "file:///app/buffer.cr";
        server.index_source(uri, Some("old"), None);
        server.test_open(uri, 2, "overlay");
        let revision = server.memo.revisions.now;
        server.change_text(uri, 1, "stale");
        assert_eq!(server.memo.revisions.now, revision);
        server.index_source(uri, None, None);
        assert!(server.memo.revisions.files.contains_key(uri));
        server.close_document(uri);
        assert!(server.memo.revisions.files.is_empty());
    }

    #[test]
    fn foreign_documents_do_not_invalidate_built_programs() {
        let mut server = AnalysisHost::default();
        let uri = "file:///app/main.cr";
        server.index_source(uri, Some("def run; end"), None);
        let program = server.memo.revisions.program;
        // An editor's git: copy of the file differs from every disk entry.
        let copy = "git:/app/main.cr?%7B%22ref%22%3A%22HEAD%22%7D";
        server.test_open(copy, 1, "def old; end");
        server.close_document(copy);
        assert_eq!(server.memo.revisions.program, program);
        // An unsaved workspace buffer still changes the program.
        server.test_open(uri, 1, "def other; end");
        assert!(server.memo.revisions.program > program);
    }

    #[test]
    fn editing_a_file_keeps_macros_that_only_check_for_it() {
        for (check, kept) in [("file_exists?", true), ("read_file", false)] {
            let mut server = AnalysisHost::default();
            server.setup(serde_json::json!({"workspaceFolders":[{"uri":"file:///app"}]}));
            let (main, view) = ("file:///app/main.cr", "file:///app/view.jbuilder");
            let source = format!("{{% if {check}(\"view.jbuilder\") %}}def found; end{{% end %}}");
            server.index_source(view, Some("json.one 1"), None);
            server.index_source(main, Some(&source), None);
            server.test_open(main, 1, &source);
            server.test_open(view, 1, "json.one 1");
            server.prepare_live(main).unwrap();
            assert!(server.macros.live.file_count() > 0);
            server.change_text(view, 2, "json.two 2");
            assert_eq!(server.macros.live.file_count() > 0, kept, "{check}");
        }
    }
}
