//! Synchronize workspace sources and unsaved documents.
use super::*;
use crate::analysis::macro_api::MacroApi;

// Accept only a simple top-level shard name. Leave target selection,
// complex YAML and ambiguous manifests to explicit configuration.
fn library_name(manifest: &str) -> Option<&str> {
    let mut name = None;
    for line in manifest.lines() {
        let line = line.split('#').next()?.trim_end();
        if line.is_empty() || line.starts_with(' ') || line == "---" && name.is_none() {
            continue;
        }
        let (key, value) = line.split_once(':')?;
        match key.trim_end() {
            "targets" => return None,
            "name" if name.is_none() && value.starts_with(char::is_whitespace) => {
                let raw = value.trim();
                let value = raw
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .or_else(|| raw.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                    .unwrap_or(raw);
                if !value.starts_with(|c: char| c.is_ascii_alphanumeric())
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    return None;
                }
                name = Some(value);
            }
            key if !key.is_empty()
                && key != "name"
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
            {
                continue;
            }
            _ => return None,
        }
    }
    name
}

/// Whole-buffer synchronization. Missing text is rejected only for a
/// current replacement so delayed invalid notifications remain harmless.
pub enum DocumentChange<'a> {
    Open {
        uri: &'a str,
        language: Option<&'a str>,
        version: i64,
        text: &'a str,
    },
    Replace {
        uri: &'a str,
        version: i64,
        text: Option<&'a str>,
    },
    Close(&'a str),
}

impl AnalysisHost {
    pub fn root_manifest(&self, uri: &str) -> bool {
        self.programs.projects.iter().any(|p| {
            p.discovers_library()
                && uri
                    .rsplit_once('/')
                    .is_some_and(|(dir, _)| dir == p.root.trim_end_matches('/'))
        })
    }

    pub fn index_source(&mut self, uri: &str, text: Option<&str>, language: Option<&str>) {
        self.index_file(uri, text, language, false, None);
    }

    pub fn index_stdlib(&mut self, uri: &str, text: Option<&str>, root: Option<&str>) {
        self.index_file(uri, text, None, true, root);
    }

    fn index_file(
        &mut self,
        uri: &str,
        text: Option<&str>,
        language: Option<&str>,
        sdk: bool,
        root: Option<&str>,
    ) {
        // Nested manifests mark visibility boundaries only.
        if let Some((_, name)) = uri.rsplit_once('/')
            && (name == "shard.yml"
                || (self.workspace.windows_files
                    && uri.starts_with("file://")
                    && name.eq_ignore_ascii_case("shard.yml")))
        {
            let dir = &uri[..uri.len() - name.len()];
            if let Some(project) = self
                .programs
                .projects
                .iter_mut()
                .find(|p| p.root == dir && p.discovers_library())
            {
                let library = text
                    .and_then(library_name)
                    .map(|name| format!("{dir}src/{name}.cr"))
                    .filter(|entry| !project.program().entries.contains(entry));
                if library != project.library {
                    project.library = library;
                    self.invalidate(ChangeSet::Target(Some(dir)));
                }
            }
            let root = self.shard_key(dir);
            let changed = if text.is_some() {
                self.programs.shard_roots.insert(root.into_owned())
            } else {
                self.programs.shard_roots.remove(root.as_ref())
            };
            if changed {
                self.invalidate(ChangeSet::Input(Some(dir)));
            }
            return;
        }

        if !sdk
            && text.is_some_and(|text| {
                self.workspace
                    .sources
                    .get(uri)
                    .is_some_and(|last| last.text == *text)
            })
        {
            return;
        }
        // A save confirming the current buffer changes the disk
        // fallback, but didChange already updated the active program.
        let current = self
            .workspace
            .open
            .get(uri)
            .is_some_and(|f| !sdk && text == Some(&f.doc.text));
        let macro_sdk = sdk && uri.ends_with("/compiler/crystal/macros.cr");
        match text {
            Some(text) => {
                let template = self.parse_as_template(uri, language, text);
                let key = if sdk {
                    (self.workspace.sdk_cache.is_some() && !template)
                        .then(|| IndexCache::sdk_key(text))
                } else {
                    self.workspace
                        .project_cache
                        .as_ref()
                        .map(|_| Source::cache_key(text, template, self.target(uri)))
                };
                // Share declarations across targets unless collecting the
                // file evaluated an import guard or skip_file directive.
                let keys = key.map(|key| {
                    use std::hash::{DefaultHasher, Hash, Hasher};
                    let mut h = DefaultHasher::new();
                    let targets =
                        Project::target_key(&self.programs.projects, &self.programs.default_target);
                    (key, targets, macro_sdk).hash(&mut h);
                    (key, h.finish())
                });
                let cached = keys.and_then(|(key, scoped_key)| {
                    if macro_sdk {
                        let (index, mut api) = self
                            .workspace
                            .sdk_cache
                            .as_mut()?
                            .restore::<MacroApi>(scoped_key, &self.workspace.paths)?;
                        api.uri = uri.into();
                        self.macros.macro_api = api;
                        return Some((index, None));
                    }
                    let cache = if sdk {
                        self.workspace.sdk_cache.as_mut()?
                    } else {
                        self.workspace.project_cache.as_mut()?
                    };
                    let key = if cache.contains(key) { key } else { scoped_key };
                    if sdk {
                        let (index, ()) = cache.restore(key, &self.workspace.paths)?;
                        Some((index, None))
                    } else {
                        let (index, mut source) =
                            cache.restore::<Source>(key, &self.workspace.paths)?;
                        source.restore(text, self.target(uri));
                        Some((index, Some(source)))
                    }
                });
                if sdk && self.workspace.stdlib_root.is_none() {
                    // A nested file can arrive first. Hosts know the root,
                    // older clients only sent the original core files.
                    self.workspace.stdlib_root = root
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
                // Capture the scan snapshot. An unused SDK file needs neither
                // a syntax tree nor declarations until a program imports it.
                if sdk
                    && !macro_sdk
                    && !template
                    && cached.is_none()
                    && self.workspace.index_state == IndexState::Scanning
                    && let Some(config) = self.workspace.sdk_config.clone()
                {
                    let paths = self.workspace.paths.clone();
                    let text = text.to_owned();
                    let lazy = DiskIndex::Deferred(std::sync::LazyLock::new(Box::new(move || {
                        let doc = Document::new(&mut crate::parser(), text, 0);
                        let mut index = Project::collect(&paths, &config.0, &config.1, &doc);
                        index.source_key = key;
                        let cache_key = keys.map(|(plain, scoped)| {
                            if IndexCache::target_independent(&doc) {
                                plain
                            } else {
                                scoped
                            }
                        });
                        (Box::new(index), cache_key)
                    })));
                    self.workspace.disk.insert(uri.into(), lazy);
                    self.invalidate(ChangeSet::Disk { uri, sdk, current });
                    return;
                }
                let (mut index, source) = cached.unwrap_or_else(|| {
                    // A matching save already has an index for these exact bytes.
                    // Reuse its limit flags too. Recovery and language changes
                    // still get a fresh parse before the overlay can close.
                    let matching = self.workspace.open.get(uri).filter(|_| current);
                    let (doc, index) = if let Some(file) = matching
                        && file.doc.template.is_some() == template
                        && file.doc.recovered_dots.is_empty()
                        && !file.doc.tree.root_node().has_error()
                    {
                        (file.doc.clone(), file.index.clone())
                    } else {
                        let doc = if template {
                            Document::new_ecr(&mut self.workspace.parser, text.to_owned(), 0)
                        } else {
                            Document::new(&mut self.workspace.parser, text.to_owned(), 0)
                        };
                        let paths = if let Some(file) = matching {
                            file.index.paths.clone()
                        } else if self.workspace.disk.contains_key(uri) {
                            Default::default()
                        } else {
                            self.workspace.paths.clone()
                        };
                        if macro_sdk {
                            self.macros.macro_api = MacroApi::collect(&doc, uri, &paths);
                        }
                        let index = Project::collect(
                            &paths,
                            &self.programs.projects,
                            &self.programs.default_target,
                            &doc,
                        );
                        (doc, index)
                    };
                    let key = keys.map(|(k, scoped_key)| {
                        if macro_sdk || !IndexCache::target_independent(&doc) {
                            scoped_key
                        } else {
                            k
                        }
                    });
                    let source = (!sdk).then(|| Source::collect(doc, self.target(uri)));
                    if let Some(key) = key {
                        if let Some(source) = &source
                            && let Some(cache) = &mut self.workspace.project_cache
                        {
                            cache.record(key, &index, source);
                        } else if sdk && let Some(cache) = &mut self.workspace.sdk_cache {
                            if macro_sdk {
                                cache.record(key, &index, &self.macros.macro_api);
                            } else {
                                cache.record(key, &index, &());
                            }
                        }
                    }
                    (index, source)
                });
                index.source_key = key;
                self.workspace
                    .disk
                    .insert(uri.into(), DiskIndex::Ready(Box::new(index)));
                if let Some(source) = source {
                    if let Some(old) = self.workspace.sources.get(uri) {
                        self.workspace.spellings.remove(uri, old);
                    }
                    self.workspace.spellings.insert(uri, &source);
                    self.workspace.sources.insert(uri.to_owned(), source);
                }
            }
            None => {
                if macro_sdk {
                    self.macros.macro_api = Default::default();
                }
                self.workspace.disk.remove(uri);
                if let Some(old) = self.workspace.sources.remove(uri) {
                    self.workspace.spellings.remove(uri, &old);
                }
            }
        }
        self.invalidate(ChangeSet::Disk { uri, sdk, current });
    }

    /// No program can import a document outside the workspace schemes, such
    /// as the git: copy an editor opens to show changes. Opening or closing
    /// it must not invalidate the programs that are already built.
    fn foreign(&self, uri: &str) -> bool {
        let Some((scheme, _)) = uri.split_once(':') else {
            return true;
        };
        !matches!(scheme, "file" | "untitled")
            && !self.programs.projects.iter().any(|p| {
                p.root
                    .split_once(':')
                    .is_some_and(|(root, _)| root == scheme)
            })
    }

    /// Returns false for an ignored version or a redundant close.
    pub fn apply_change(&mut self, change: DocumentChange<'_>) -> Result<bool, &'static str> {
        match change {
            DocumentChange::Open {
                uri,
                language,
                version,
                text,
            } => {
                self.open_document(uri, language, version, text.into());
                Ok(true)
            }
            DocumentChange::Replace { uri, version, text } => {
                self.replace_document(uri, version, text)
            }
            DocumentChange::Close(uri) => Ok(self.remove_document(uri)),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_indexed(&mut self, uri: &str) -> Result<(), &'static str> {
        let text = self
            .workspace
            .sources
            .get(uri)
            .ok_or("File missing from workspace index")?
            .text
            .to_string();
        self.open_document(uri, None, 1, text);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn close_document(&mut self, uri: &str) {
        self.remove_document(uri);
    }

    fn open_document(&mut self, uri: &str, language: Option<&str>, version: i64, text: String) {
        let doc = if self.parse_as_template(uri, language, &text) {
            Document::new_ecr(&mut self.workspace.parser, text, version)
        } else {
            Document::new(&mut self.workspace.parser, text, version)
        };
        let saved = self.workspace.matches_disk(uri, &doc);
        let changed = (self.workspace.open.contains_key(uri) || !saved) && !self.foreign(uri);
        // The overlay needs its own syntax tree, but declarations contain
        // source spans, not tree IDs. Reuse the unexpanded disk index only
        // for identical bytes and language, with no recovery or target reads.
        let disk = saved.then(|| &*self.workspace.disk[uri]);
        let mut index = if let Some(index) = disk
            && !index.incomplete
            && doc.complete_root().is_some()
            && IndexCache::target_independent(&doc)
        {
            let mut copy = index.clone();
            copy.source_key = None;
            copy
        } else {
            let paths = disk.map(|index| index.paths.clone()).unwrap_or_default();
            Project::collect(
                &paths,
                &self.programs.projects,
                &self.programs.default_target,
                &doc,
            )
        };
        // Programs already use the open or saved file. A different buffer is
        // an edit of it, which only invalidates what its declarations affect.
        // Only a file that is new to every program resets them all.
        let saved_index = changed
            .then(|| {
                self.workspace.open.get(uri).map(|f| &f.index).or(self
                    .workspace
                    .disk
                    .get(uri)
                    .map(|index| &**index))
            })
            .flatten()
            .cloned();
        let edit = saved_index.is_some();
        self.workspace.open.insert(
            uri.to_owned(),
            OpenFile {
                hosts: OnceLock::new(),
                view: OnceLock::new(),
                report: OnceLock::new(),
                index: saved_index.unwrap_or_else(|| std::mem::take(&mut index)),
                doc,
            },
        );
        if edit {
            self.invalidate(ChangeSet::Edit(uri, &mut index, None));
        } else {
            self.invalidate(ChangeSet::Overlay { uri, changed });
        }
    }

    fn replace_document(
        &mut self,
        uri: &str,
        version: i64,
        text: Option<&str>,
    ) -> Result<bool, &'static str> {
        let f = self
            .workspace
            .open
            .get_mut(uri)
            .ok_or("Invalid parameters")?;
        if version <= f.doc.version {
            return Ok(false);
        }
        // Keep the old tree alive through the reparse, so node ids it
        // shares with the new tree identify reused nodes. A copy has its
        // own root id, so record the one cached types were keyed by.
        let old = (
            f.doc.tree.clone(),
            f.doc.tree.root_node().id(),
            f.doc.text.clone(),
        );
        {
            let _parse = super::profile::span("parse");
            f.doc.change(
                &mut self.workspace.parser,
                text.ok_or("Invalid parameters")?.to_owned(),
                version,
            );
        }
        let mut next = {
            let _index = super::profile::span("index");
            // An edit inside one method body only re-indexes that method.
            f.index.reindex_body(&f.doc).unwrap_or_else(|| {
                Project::collect(
                    &Default::default(),
                    &self.programs.projects,
                    &self.programs.default_target,
                    &f.doc,
                )
            })
        };
        self.invalidate(ChangeSet::Edit(
            uri,
            &mut next,
            Some((&old.0, old.1, &old.2)),
        ));
        Ok(true)
    }

    fn remove_document(&mut self, uri: &str) -> bool {
        let Some(file) = self.workspace.open.get(uri) else {
            return false;
        };
        let changed = !self.workspace.matches_disk(uri, &file.doc) && !self.foreign(uri);
        if changed && let Some(saved) = self.workspace.disk.get(uri) {
            // Closing an unsaved buffer edits the file back to its saved
            // declarations. Then the saved document replaces the overlay.
            let mut saved = (**saved).clone();
            self.invalidate(ChangeSet::Edit(uri, &mut saved, None));
            self.workspace.open.remove(uri);
            self.invalidate(ChangeSet::Overlay {
                uri,
                changed: false,
            });
            self.refresh_expansions(uri);
        } else {
            self.workspace.open.remove(uri);
            self.invalidate(ChangeSet::Overlay { uri, changed });
        }
        true
    }
}
