//! Workspace changes and their effects on derived query data.
use super::*;
use crate::analysis::inference::CachedTypes;

/// Each memo was read against a single immutable snapshot. The newest
/// revision of its inputs is enough to check the entire read set.
pub(super) struct Memo<K, V> {
    pub key: K,
    pub value: V,
    pub at: u64,
}

/// Expression types for the most recently analyzed files. Switching between
/// a few files keeps each one's types until a change invalidates them.
/// Each entry is already bounded in size before it is cached.
#[derive(Default)]
pub(super) struct TypeMemos(VecDeque<Memo<String, CachedTypes>>);

impl TypeMemos {
    pub(super) const FILES: usize = 8;

    pub(super) fn take(&mut self, uri: &str) -> Option<CachedTypes> {
        let i = self.0.iter().position(|m| m.key == uri)?;
        self.0.remove(i).map(|m| m.value)
    }

    pub(super) fn keep(&mut self, memo: Option<Memo<String, CachedTypes>>) {
        if let Some(memo) = memo {
            self.0.push_front(memo);
            self.0.truncate(Self::FILES);
        }
    }

    #[cfg(test)]
    pub(super) fn get(&self, uri: &str) -> Option<&Memo<String, CachedTypes>> {
        self.0.iter().find(|m| m.key == uri)
    }

    #[cfg(test)]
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
    Scope,
}

impl Server {
    fn sdk_file(&self, uri: &str) -> bool {
        self.stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root))
    }

    pub(super) fn invalidate(&mut self, change: ChangeSet<'_>) {
        use ChangeSet::*;
        self.revisions.now += 1;
        match change {
            Disk { uri, sdk, current } => {
                let discarded = !sdk
                    && Project::find(&self.projects, uri)
                        .map(|p| p.root.clone())
                        .is_some_and(|root| self.discard_expansions(&root));
                if !current {
                    self.revisions.tree(
                        uri,
                        self.disk.contains_key(uri) || self.open.contains_key(uri),
                    );
                    let inputs = self.inputs.get_mut().unwrap();
                    inputs.changed(uri);
                    inputs.forget(uri);
                    if sdk || self.sdk_file(uri) {
                        self.sdk = Default::default();
                    }
                }
                if !current || discarded {
                    self.reset_program();
                }
            }
            Overlay { uri, changed } => {
                // Even a byte-identical reopen creates a different tree.
                let opening = self.open.contains_key(uri);
                self.revisions
                    .tree(uri, opening || self.disk.contains_key(uri));
                if changed {
                    let inputs = self.inputs.get_mut().unwrap();
                    if opening {
                        inputs.changed(uri);
                    } else {
                        inputs.forget(uri);
                    }
                    if self.sdk_file(uri) {
                        self.sdk = Default::default();
                    }
                    self.reset_program();
                }
                if opening || changed {
                    self.refresh_expansions(uri);
                }
            }
            Edit(uri, index, old) => self.replace_index(uri, std::mem::take(index), old),
            Target(root) => {
                self.inputs.get_mut().unwrap().reset(root);
                for (uri, file) in &mut self.open {
                    if root.is_none_or(|root| uri.starts_with(root)) {
                        file.view.take();
                    }
                }
                if let Some(root) = root {
                    self.discard_expansions(root);
                } else {
                    self.expansions = Default::default();
                }
                self.sdk = Default::default();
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
            Scope => {
                self.revisions.program = self.revisions.now;
                self.revisions.types = self.revisions.now;
            }
            Rebuilt(changes) => {
                use microlite_index::observable::Changes;
                self.revisions.program = self.revisions.now;
                match changes {
                    Changes::None => {}
                    Changes::Members(changed) => self.types.0.retain(|m| {
                        !changed.iter().any(|(owner, qualified, name)| {
                            m.value.depends_on(owner, qualified, name)
                        })
                    }),
                    Changes::All => self.revisions.types = self.revisions.now,
                }
            }
        }

        // Evict immediately. A stale entry could otherwise retain the last
        // program's interner until the editor asks another question.
        let rev = &self.revisions;
        self.types.0.retain(|m| {
            m.at >= rev.types && rev.files.get(&m.key).is_some_and(|file| m.at >= file.tree)
        });
        let carried = self.carried.take();
        self.types.keep(carried);
        if rev.program == rev.now {
            self.references.retain(|m| m.at >= rev.program);
            for file in self.open.values_mut() {
                file.hosts.take();
                file.report.take();
            }
        }
        if rev.membership == rev.now || rev.imports == rev.now {
            self.graphs.get_mut().unwrap().retain(|m| {
                m.at >= rev.membership
                    && m.value
                        .paths
                        .iter()
                        .all(|path| rev.files.get(path).is_some_and(|file| m.at >= file.imports))
            });
        }
    }

    fn reset_program(&mut self) {
        self.revisions.membership = self.revisions.now;
        self.revisions.program = self.revisions.now;
        self.revisions.types = self.revisions.now;
        self.previous_sdk = None;
        self.live = Default::default();
    }

    fn replace_index(
        &mut self,
        uri: &str,
        next: Index,
        old: Option<(&tree_sitter::Tree, usize, &str)>,
    ) {
        let sdk_file = self.sdk_file(uri);
        let f = self.open.get_mut(uri).expect("editing an open document");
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
        self.revisions.tree(uri, true);
        if input_changed || next.skipped_by != f.index.skipped_by {
            self.revisions.membership = self.revisions.now;
        } else if imports_changed {
            self.revisions.imports = self.revisions.now;
            self.revisions.files.get_mut(uri).unwrap().imports = self.revisions.now;
        }
        let macros = super::profile::span("macros");
        // Whether the live macro graph survives this edit, and whether it
        // still has to be rebuilt and compared.
        let mut kept = false;
        let mut pending = false;
        if imports_changed
            || input_changed
            || self.expansions.affects(uri, &f.index)
            || self.expansions.affects(uri, &next)
        {
            self.live = Default::default();
            if sdk_file {
                self.sdk = Default::default();
            }
        } else if sdk_file && let Some(graph) = self.sdk.displaced(uri, &f.index, &next) {
            self.live = Default::default();
            if let Some(mut saved) = previous
                && let Some((path, old)) = &saved.edit
                && path == uri
                && saved.graph.refresh(uri, old, &next)
            {
                self.sdk = saved.graph;
            } else if graph.file_count() > 0 {
                self.previous_sdk = Some(Box::new(PreviousSdk {
                    graph,
                    edit: Some((uri.to_owned(), std::mem::take(&mut f.index))),
                }));
            }
        } else {
            // A displaced graph is rebuilt on the next request, which then
            // compares what it generates with what this one did.
            match self.live.displaced(uri, &f.index, &next) {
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
            kept = false;
            // A constant reads inputs under its own URI, even when another
            // file expands it. Re-evaluate those callers to renew the watches.
            self.live = Default::default();
        }
        drop(macros);
        // Other files' types read only what this file declares. Keep them
        // when nothing they can observe changed.
        use microlite_index::observable::Changes;
        let forced =
            !kept || imports_changed || input_changed || sdk_file || self.expansions.involves(uri);
        let changes = if forced {
            self.displaced_live = None;
            Changes::All
        } else {
            f.index.observable_changes(&next)
        };
        let observable = changes != Changes::None;
        // Within the edited file, types outside the edited methods stay valid
        // under the same conditions.
        if !observable
            && let Some((old, old_root, _)) = old
            && let Some(keep) = super::carry::reusable(old, &f.doc)
        {
            let new_root = f.doc.tree.root_node().id();
            self.carried = self
                .types
                .take(uri)
                .and_then(|saved| saved.carry(old_root, new_root, |id| keep.contains(&id)))
                .map(|value| self.revisions.memo(uri.to_owned(), value));
        }
        // Reports, references and ECR hosts read call sites anywhere. An
        // edit inside method bodies that changed nothing observable can
        // only affect the ones whose names those methods spell.
        let region = (!observable && !pending)
            .then(|| {
                old.and_then(|(tree, _, text)| super::carry::edited_region(tree, text, &f.doc))
            })
            .flatten();
        f.index = next;
        f.view.take();
        if let Some(region) = region {
            self.forget_call_sites(uri, &region);
        } else {
            self.revisions.program = self.revisions.now;
        }
        match changes {
            Changes::None => {}
            // Only types whose queries looked up one of these members.
            Changes::Members(changed) => self.types.0.retain(|m| {
                !changed
                    .iter()
                    .any(|(owner, qualified, name)| m.value.depends_on(owner, qualified, name))
            }),
            Changes::All => self.revisions.types = self.revisions.now,
        }
        self.refresh_expansions(uri);
    }
}

impl Server {
    // Drop what the old and new text of edited methods can change: this
    // file's report and hosts, reports of files declaring a method spelled
    // there, references with a location here or named there, and ECR hosts
    // if a method renders.
    fn forget_call_sites(&mut self, uri: &str, region: &str) {
        let words: HashSet<&str> = region
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .collect();
        let spelled = |name: &str| words.contains(name.trim_end_matches(['?', '!', '=']));
        let renders = ["render", "embed", "ECR"].iter().any(|w| words.contains(w));
        for (key, file) in &mut self.open {
            if key == uri
                || renders
                || file
                    .index
                    .declarations
                    .iter()
                    .any(|d| d.kind == 6 && spelled(&d.name))
            {
                file.report.take();
                file.hosts.take();
            }
        }
        self.references.retain(|m| {
            let name = serde_json::from_slice::<(String, bool, serde_json::Value)>(&m.key.symbol)
                .map(|(name, _, _)| name)
                .unwrap_or_default();
            m.key.uri != uri
                && !name.is_empty()
                && !spelled(&name)
                && !String::from_utf8_lossy(&m.value).contains(uri)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_paths_retire_only_when_the_last_overlay_closes() {
        let mut server = Server::default();
        let uri = "file:///app/buffer.cr";
        server
            .dispatch("microlite/file", &json!({"uri":uri, "text":"old"}))
            .unwrap();
        server
            .dispatch(
                "textDocument/didOpen",
                &json!({"textDocument":{"uri":uri, "version":2,"text":"overlay"}}),
            )
            .unwrap();
        let revision = server.revisions.now;
        server.dispatch("textDocument/didChange",&json!({"textDocument":{"uri":uri,"version":1},"contentChanges":[{"text":"stale"}]})).unwrap();
        assert_eq!(server.revisions.now, revision);
        server
            .dispatch("microlite/file", &json!({"uri":uri,"text":null}))
            .unwrap();
        assert!(server.revisions.files.contains_key(uri));
        server
            .dispatch(
                "textDocument/didClose",
                &json!({"textDocument":{"uri":uri}}),
            )
            .unwrap();
        assert!(server.revisions.files.is_empty());
    }

    #[test]
    fn foreign_documents_do_not_invalidate_built_programs() {
        let mut server = Server::default();
        let uri = "file:///app/main.cr";
        server
            .dispatch("microlite/file", &json!({"uri":uri, "text":"def run; end"}))
            .unwrap();
        let program = server.revisions.program;
        // An editor's git: copy of the file differs from every disk entry.
        let copy = "git:/app/main.cr?%7B%22ref%22%3A%22HEAD%22%7D";
        server
            .dispatch(
                "textDocument/didOpen",
                &json!({"textDocument":{"uri":copy, "version":1,"text":"def old; end"}}),
            )
            .unwrap();
        server
            .dispatch(
                "textDocument/didClose",
                &json!({"textDocument":{"uri":copy}}),
            )
            .unwrap();
        assert_eq!(server.revisions.program, program);
        // An unsaved workspace buffer still changes the program.
        server
            .dispatch(
                "textDocument/didOpen",
                &json!({"textDocument":{"uri":uri, "version":1,"text":"def other; end"}}),
            )
            .unwrap();
        assert!(server.revisions.program > program);
    }
}
