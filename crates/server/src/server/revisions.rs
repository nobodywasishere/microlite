//! Workspace changes and their effects on derived query data.
use super::*;

impl Server {
    // Captures depend on callers, macros and generated files, including
    // sources outside the require graph. Cache only while the program is stable.
    pub(super) fn clear_queries(&mut self) {
        self.types = None;
        self.references.clear();
        for f in self.open.values_mut() {
            f.hosts.take();
            f.report.take();
        }
    }

    pub(super) fn clear_program(&mut self) {
        self.previous_sdk = None;
        self.clear_queries();
        self.live = Default::default();
        self.graphs.get_mut().unwrap().clear();
    }

    pub(super) fn replace_index(&mut self, uri: &str, next: Index) {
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
