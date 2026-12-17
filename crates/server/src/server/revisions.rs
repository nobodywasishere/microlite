//! Workspace changes and their effects on derived query data.
use super::*;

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
    Edit(&'a str, &'a mut Index),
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
        match change {
            Disk { uri, sdk, current } => {
                let discarded = !sdk
                    && Project::find(&self.projects, uri)
                        .map(|p| p.root.clone())
                        .is_some_and(|root| self.discard_expansions(&root));
                if !current {
                    let inputs = self.inputs.get_mut().unwrap();
                    inputs.changed(uri);
                    inputs.forget(uri);
                    if sdk || self.sdk_file(uri) {
                        self.sdk = Default::default();
                    }
                }
                if !current || discarded {
                    self.clear_program();
                }
            }
            Overlay { uri, changed } => {
                // Even a byte-identical reopen creates a different tree.
                self.types = None;
                let opening = self.open.contains_key(uri);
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
                    self.clear_program();
                }
                if opening || changed {
                    self.refresh_expansions(uri);
                }
            }
            Edit(uri, index) => self.replace_index(uri, std::mem::take(index)),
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
                self.clear_program();
            }
            Input(root) => {
                if let Some(root) = root {
                    self.discard_expansions(root);
                }
                self.clear_program();
            }
            BeginExpansions(root) => {
                if self.discard_expansions(root) {
                    self.clear_program();
                }
            }
            InstalledExpansions => {
                self.clear_reflected_sdk();
                self.clear_program();
            }
            Scope => self.clear_queries(),
        }
    }

    // Captures depend on callers, macros and generated files, including
    // sources outside the require graph. Cache only while the program is stable.
    fn clear_queries(&mut self) {
        self.types = None;
        self.references.clear();
        for f in self.open.values_mut() {
            f.hosts.take();
            f.report.take();
        }
    }

    fn clear_program(&mut self) {
        self.previous_sdk = None;
        self.clear_queries();
        self.live = Default::default();
        self.graphs.get_mut().unwrap().clear();
    }

    fn replace_index(&mut self, uri: &str, next: Index) {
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
        if imports_changed || input_changed {
            self.graphs.get_mut().unwrap().clear();
        }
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
            self.live.refresh(uri, &f.index, &next);
        }
        if self.live.file_count() == 0 {
            self.inputs.get_mut().unwrap().forget(uri);
        }
        f.index = next;
        f.view.take();
        self.clear_queries();
        self.refresh_expansions(uri);
    }
}
