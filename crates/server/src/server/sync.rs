//! Synchronize workspace sources and unsaved documents.
use super::dispatch::{INVALID, Reply};
use super::*;

impl Server {
    pub(super) fn index_file(&mut self, method: &str, params: &Value) -> Reply {
        let uri = params["uri"].as_str().ok_or(INVALID)?;
        if method == "microlite/file"
            && params["text"]
                .as_str()
                .is_some_and(|text| self.sources.get(uri).is_some_and(|last| last.text == *text))
        {
            return Ok(Value::Null);
        }
        // A save confirming the current buffer changes the disk
        // fallback, but didChange already updated the active program.
        let current = method == "microlite/file"
            && self
                .open
                .get(uri)
                .is_some_and(|f| params["text"].as_str() == Some(&f.doc.text));
        if !current {
            self.inputs.get_mut().unwrap().changed(uri);
            self.inputs.get_mut().unwrap().forget(uri);
            self.clear_program();
            if method == "microlite/stdlib"
                || self
                    .stdlib_root
                    .as_ref()
                    .is_some_and(|root| uri.starts_with(root))
            {
                self.sdk = Default::default();
            }
        }
        if method == "microlite/file"
            && let Some(project) = Project::find(&self.projects, uri)
        {
            self.invalidate_expansions(&project.root.clone());
        }
        let macro_sdk =
            method == "microlite/stdlib" && uri.ends_with("/compiler/crystal/macros.cr");
        match params.get("text") {
            Some(Value::String(text)) => {
                let doc = if self.parse_as_template(uri, &params["languageId"], text) {
                    Document::new_ecr(&mut self.parser, text.clone(), 0)
                } else {
                    Document::new(&mut self.parser, text.clone(), 0)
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
                if method == "microlite/file" {
                    if let Some(old) = self.sources.get(uri) {
                        self.spellings.remove(uri, old);
                    }
                    let source = Source::collect(doc, self.target(uri));
                    self.spellings.insert(uri, &source);
                    self.sources.insert(uri.to_owned(), source);
                }
                if method == "microlite/stdlib" && self.stdlib_root.is_none() {
                    // A nested file can arrive first. Hosts know the root,
                    // older clients only sent the original core files.
                    self.stdlib_root = params["rootUri"]
                        .as_str()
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
            Some(Value::Null) => {
                if macro_sdk {
                    self.macro_api = Default::default();
                }
                self.disk.remove(uri);
                if let Some(old) = self.sources.remove(uri) {
                    self.spellings.remove(uri, &old);
                }
            }
            _ => return Err(INVALID),
        }
        Ok(Value::Null)
    }

    pub(super) fn did_open(&mut self, uri: &str, file: &Value) -> Reply {
        let sdk_file = self
            .stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root));
        let version = || file["version"].as_i64().ok_or(INVALID);
        let text = file["text"].as_str().ok_or(INVALID)?.to_owned();
        let doc = if self.parse_as_template(uri, &file["languageId"], &text) {
            Document::new_ecr(&mut self.parser, text, version()?)
        } else {
            Document::new(&mut self.parser, text, version()?)
        };
        let saved = self.matches_disk(uri, &doc);
        if self.open.contains_key(uri) || !saved {
            self.inputs.get_mut().unwrap().changed(uri);
            self.clear_program();
            if sdk_file {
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

    pub(super) fn did_change(&mut self, uri: &str, params: &Value) -> Reply {
        let file = &params["textDocument"];
        let sdk_file = self
            .stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root));
        let version = || file["version"].as_i64().ok_or(INVALID);
        let f = self.open.get_mut(uri).ok_or(INVALID)?;
        let version = version()?;
        if version > f.doc.version {
            let change = params["contentChanges"]
                .as_array()
                .and_then(|v| v.last())
                .ok_or(INVALID)?;
            if change.get("range").is_some() {
                return Err(INVALID);
            }
            f.doc.change(
                &mut self.parser,
                change["text"].as_str().ok_or(INVALID)?.to_owned(),
                version,
            );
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
        }
        Ok(Value::Null)
    }

    pub(super) fn did_close(&mut self, uri: &str) -> Reply {
        let sdk_file = self
            .stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root));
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
