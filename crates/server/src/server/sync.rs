//! Synchronize workspace sources and unsaved documents.
use super::dispatch::{INVALID, Reply};
use super::params::{Change, DiskFile, Open};
use super::*;

impl Server {
    fn sdk_file(&self, uri: &str) -> bool {
        self.stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root))
    }

    pub(super) fn index_file(&mut self, file: DiskFile<'_>) -> Reply {
        let DiskFile {
            uri,
            root,
            sdk,
            language,
            text,
        } = file;
        let source = text.ok().flatten();
        if !sdk
            && source
                .is_some_and(|text| self.sources.get(uri).is_some_and(|last| last.text == *text))
        {
            return Ok(Value::Null);
        }
        // A save confirming the current buffer changes the disk
        // fallback, but didChange already updated the active program.
        let current = !sdk
            && self
                .open
                .get(uri)
                .is_some_and(|f| source == Some(&f.doc.text));
        if !current {
            self.inputs.get_mut().unwrap().changed(uri);
            self.inputs.get_mut().unwrap().forget(uri);
            self.clear_program();
            if sdk || self.sdk_file(uri) {
                self.sdk = Default::default();
            }
        }
        if !sdk && let Some(project) = Project::find(&self.projects, uri) {
            self.invalidate_expansions(&project.root.clone());
        }
        let macro_sdk = sdk && uri.ends_with("/compiler/crystal/macros.cr");
        match text? {
            Some(text) => {
                let doc = if self.parse_as_template(uri, language, text) {
                    Document::new_ecr(&mut self.parser, text.to_owned(), 0)
                } else {
                    Document::new(&mut self.parser, text.to_owned(), 0)
                };
                let paths = if current {
                    self.open[uri].index.paths.clone()
                } else if self.disk.contains_key(uri) {
                    Default::default()
                } else {
                    self.paths.clone()
                };
                if macro_sdk {
                    self.macro_api =
                        crate::analysis::macro_api::MacroApi::collect(&doc, uri, &paths);
                }
                self.disk.insert(
                    uri.into(),
                    Project::collect(&paths, &self.projects, &self.default_target, &doc),
                );
                if !sdk {
                    if let Some(old) = self.sources.get(uri) {
                        self.spellings.remove(uri, old);
                    }
                    let source = Source::collect(doc, self.target(uri));
                    self.spellings.insert(uri, &source);
                    self.sources.insert(uri.to_owned(), source);
                }
                if sdk && self.stdlib_root.is_none() {
                    // A nested file can arrive first. Hosts know the root,
                    // older clients only sent the original core files.
                    self.stdlib_root = root
                        .map(|root| format!("{}/", root.trim_end_matches('/')))
                        .filter(|root| uri.starts_with(root))
                        .or_else(|| {
                            include_str!("../../../../stdlib.txt")
                                .lines()
                                .find_map(|name| {
                                    uri.strip_suffix(name)
                                        .filter(|s| s.ends_with('/'))
                                        .map(str::to_owned)
                                })
                        });
                }
            }
            None => {
                if macro_sdk {
                    self.macro_api = Default::default();
                }
                self.disk.remove(uri);
                if let Some(old) = self.sources.remove(uri) {
                    self.spellings.remove(uri, &old);
                }
            }
        }
        Ok(Value::Null)
    }

    pub(super) fn did_open(&mut self, file: Open<'_>) -> Reply {
        let Open {
            uri,
            language,
            version,
            text,
        } = file;
        let doc = if self.parse_as_template(uri, language, text) {
            Document::new_ecr(&mut self.parser, text.to_owned(), version)
        } else {
            Document::new(&mut self.parser, text.to_owned(), version)
        };
        let saved = self.matches_disk(uri, &doc);
        if self.open.contains_key(uri) || !saved {
            self.inputs.get_mut().unwrap().changed(uri);
            self.clear_program();
            if self.sdk_file(uri) {
                self.sdk = Default::default();
            }
        }
        let paths = if saved {
            self.disk[uri].paths.clone()
        } else {
            Default::default()
        };
        // Even a byte-identical reopen creates a different tree.
        self.types = None;
        self.open.insert(
            uri.to_owned(),
            OpenFile {
                hosts: OnceLock::new(),
                view: OnceLock::new(),
                report: OnceLock::new(),
                index: Project::collect(&paths, &self.projects, &self.default_target, &doc),
                doc,
            },
        );
        self.refresh_expansions(uri);
        Ok(Value::Null)
    }

    pub(super) fn did_change(&mut self, change: Change<'_>) -> Reply {
        let Change { uri, version, text } = change;
        let sdk_file = self.sdk_file(uri);
        let f = self.open.get_mut(uri).ok_or(INVALID)?;
        if version <= f.doc.version {
            return Ok(Value::Null);
        }
        f.doc
            .change(&mut self.parser, text.ok_or(INVALID)?.to_owned(), version);
        let next = Project::collect(
            &Default::default(),
            &self.projects,
            &self.default_target,
            &f.doc,
        );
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
        Ok(Value::Null)
    }

    pub(super) fn did_close(&mut self, uri: &str) -> Reply {
        let sdk_file = self.sdk_file(uri);
        self.types = None;
        if let Some(file) = self.open.remove(uri)
            && !self.matches_disk(uri, &file.doc)
        {
            self.inputs.get_mut().unwrap().forget(uri);
            self.clear_program();
            if sdk_file {
                self.sdk = Default::default();
            }
            self.refresh_expansions(uri);
        }
        Ok(Value::Null)
    }
}
