//! Search only workspace sources containing the spelling, one tree at a time.
mod rename;
use super::{AnalysisHost, Ctx, Document, Memo};
use crate::analysis::{
    Location, Owners,
    references::{Checked, ReferenceFile, Symbol, offsets},
};
use crate::index::templates::Site;
use percent_encoding::percent_decode_str;
pub use rename::{FileEdits, Rename};
#[cfg(test)]
use serde_json::{Value, json};
use std::collections::BTreeSet;

// Share answers only for the same spelling, binding and exact target set.
// A repeated request at the same position skips resolution altogether.
// Rename always rechecks the program without consulting this cache.
pub(super) type CachedReferences = Memo<ReferenceKey, Box<[Location]>>;

pub(super) struct ReferenceKey {
    uri: String,
    byte: usize,
    include: bool,
    symbol: Symbol,
}

impl CachedReferences {
    fn size(&self) -> usize {
        let symbol = &self.key.symbol;
        size_of::<Self>()
            + self.key.uri.capacity()
            + symbol.name.capacity()
            + symbol.declaration.as_ref().map_or(0, |id| id.heap_bytes())
            + symbol.targets.capacity() * size_of::<Location>()
            + size_of_val(&*self.value)
            + symbol
                .targets
                .iter()
                .chain(self.value.iter())
                .map(|l| l.uri.capacity())
                .sum::<usize>()
    }

    // A cached search depends on its query, its binding (even when the
    // declaration was excluded), and the positions of every result. A new
    // hit must pass exactly the same spelling filter as a fresh search.
    pub(super) fn affected_by(&self, uri: &str, edit: &super::carry::BodyEdit<'_>) -> bool {
        let symbol = &self.key.symbol;
        self.key.uri == uri
            || symbol
                .targets
                .iter()
                .chain(self.value.iter())
                .any(|l| l.uri == uri)
            || edit
                .texts()
                .iter()
                .any(|text| offsets(text, &symbol.name).next().is_some())
    }
}

impl AnalysisHost {
    pub(super) fn selected_symbol(&self, analysis: &Ctx<'_>, byte: usize) -> Option<Symbol> {
        let uri = analysis.uri;
        analysis.symbol(
            byte,
            &ReferenceFile {
                index: self.index(uri),
                imports: &|path| self.imports(uri, path),
            },
            None,
        )
    }

    pub fn source(&self, uri: &str) -> Option<&str> {
        self.workspace
            .open
            .get(uri)
            .map(|f| f.doc.text.as_str())
            .or_else(|| self.workspace.sources.get(uri).map(|s| s.text.as_str()))
    }

    pub(super) fn workspace_indices(&self) -> impl Iterator<Item = (&str, &crate::index::Index)> {
        self.workspace
            .disk
            .keys()
            .filter(|uri| !self.workspace.open.contains_key(*uri))
            .chain(self.workspace.open.keys())
            .filter_map(|uri| Some((uri.as_str(), self.index(uri)?)))
    }

    // A method local can escape its document only through a template.
    // Even a bare macro call can insert a template or a generated file
    // from another entrypoint. Use the same wrapper test as host discovery.
    fn may_render(&self, uri: &str, range: &std::ops::Range<usize>) -> bool {
        let file = &self.workspace.open[uri];
        let scope = &file.doc.text[range.clone()];
        if file.index.templates.iter().any(|s| range.contains(&s.at))
            || (file.index.guarded_templates && Site::possible_text(scope))
        {
            return true;
        }
        let names: Vec<_> = self
            .workspace_indices()
            .filter(|(uri, index)| self.is_template(uri) || !index.template_origins.is_empty())
            .filter_map(|(uri, _)| uri.rsplit('/').next())
            .map(|name| percent_decode_str(name).decode_utf8_lossy())
            .collect();
        self.workspace_indices()
            .flat_map(|(_, i)| &i.declarations)
            .filter(|d| d.macro_scope.is_some() && scope.contains(&d.name))
            .any(|d| Site::wrapper(d, &names).is_some())
    }

    fn search(
        &self,
        symbol: &Symbol,
        query: &Ctx<'_>,
        include_declaration: bool,
        new_name: Option<&str>,
    ) -> Checked<Vec<Location>> {
        if symbol.targets.is_empty() {
            return Ok(Vec::new());
        }
        // The macro SDK is available in every program, outside the runtime
        // require graph. Its members need macro lookup even on constants.
        let sdk = !symbol.local
            && symbol
                .targets
                .iter()
                .any(|t| t.uri == self.macros.macro_api.uri);
        let mut jobs = Vec::new();
        let local = query.local_method(symbol);
        let query = query.doc;
        let mut files: BTreeSet<_> = self.workspace.open.keys().map(String::as_str).collect();
        if new_name.is_none()
            && let Some(paths) = self.workspace.spellings.files(&symbol.name)
        {
            files.extend(paths);
        } else {
            files.extend(self.workspace.sources.keys().map(String::as_str));
        }
        for uri in files {
            if self.cancelled() {
                return Err("Request cancelled");
            }
            if symbol.local && symbol.targets[0].uri != uri && !self.is_template(uri) {
                continue;
            }
            let Some(text) = self.source(uri) else {
                continue;
            };
            if sdk && !text.contains("{{") && !text.contains("{%") {
                continue;
            }
            // Renaming a method can flip a responds_to? test on either spelling.
            let predicate = new_name.filter(|_| !symbol.local && text.contains("responds_to?"));
            // Rename also inspects opaque macro bodies and predicates.
            // Open buffers already have a tree and can differ from disk.
            // Raw macro content has no identifier nodes in the disk index.
            let guarded = self
                .workspace
                .sources
                .get(uri)
                .is_some_and(|s| s.needs_view(self.target(uri), sdk));
            let candidates = if let Some(range) = &local
                && uri == symbol.targets[0].uri
            {
                offsets(&text[range.clone()], &symbol.name)
                    .map(|at| at + range.start)
                    .collect()
            } else if new_name.is_none() && !self.workspace.open.contains_key(uri) && !guarded {
                self.workspace.sources[uri].candidates(&symbol.name)
            } else {
                offsets(text, &symbol.name).collect()
            };
            if candidates.is_empty() && !predicate.is_some_and(|new| text.contains(new)) {
                continue;
            }
            jobs.push((uri, text, predicate, candidates, guarded));
        }

        // Local conflicts can rule out an edit immediately. Check the
        // declaring method and the templates it names first. Keep indirect
        // captures in the search and preserve reference result order.
        if jobs.len() > 1
            && let Some(range) = local
        {
            let source = symbol.targets[0].uri.as_str();
            if !self.may_render(source, &range) {
                jobs.retain(|(uri, ..)| *uri == source);
            } else if new_name.is_some() {
                let sites = &self.workspace.open[source].index.templates;
                jobs.sort_by_cached_key(|(uri, ..)| {
                    if *uri == source {
                        return 0;
                    }
                    let path = percent_decode_str(uri).decode_utf8_lossy();
                    if sites
                        .iter()
                        .any(|s| range.contains(&s.at) && s.matches(source, &path))
                    {
                        1
                    } else {
                        2
                    }
                });
            }
        }

        // Each worker has a parser and import traversal. All read the same
        // immutable overlay snapshot. Keep small queries, rename and WASM serial.
        let owners = std::sync::OnceLock::new();
        let owners = || owners.get_or_init(|| Owners::collect(self.workspace_indices()));
        let threads = if !cfg!(target_family = "wasm") && new_name.is_none() && jobs.len() >= 24 {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get().saturating_sub(1).clamp(1, 4))
        } else {
            1
        };
        // Start expensive files first. Workers claim another candidate as
        // soon as they finish one. A single large file can dominate a batch.
        if threads > 1 {
            jobs.sort_unstable_by_key(|(_, text, _, offsets, _)| {
                std::cmp::Reverse(text.len() + offsets.len() * 1024)
            });
        }
        // Expand each root once before its file jobs fan out to workers.
        // Keep only locations across groups, so a large number of consumers
        // does not require keeping their expanded programs alive together.
        let mut groups = std::collections::BTreeMap::new();
        let mut expected = vec![0; jobs.len()];
        for (i, &(uri, ..)) in jobs.iter().enumerate() {
            if self.cancelled() {
                return Err("Request cancelled");
            }
            let roots = if sdk || symbol.local || self.is_template(uri) {
                vec![]
            } else {
                self.program_roots(uri)
            };
            expected[i] = roots.len();
            if roots.is_empty() {
                groups.entry(None).or_insert_with(Vec::new).push(i);
            }
            for root in roots {
                groups.entry(Some(root)).or_default().push(i);
            }
        }
        let mut results = vec![Vec::new(); jobs.len()];
        let mut checked = vec![0; jobs.len()];
        let mut graphs = crate::world::SearchGraphs::default();
        for (root, group) in groups {
            if self.cancelled() {
                return Err("Request cancelled");
            }
            let program;
            let mut live = &self.macros.live;
            let shared = if let Some(root) = root {
                let uri = jobs[group[0]].0;
                let (files, prelude) = self.program_and_prelude(uri, &mut graphs, Some(&root));
                let context = Self::with_prelude(files, prelude);
                if !context
                    .iter()
                    .any(|(path, _)| symbol.targets.iter().any(|t| t.uri == *path))
                {
                    continue;
                }
                if self.macros.live.matches(&context, self.target(uri)) {
                    Some(context)
                } else {
                    program = self
                        .alternate(uri, &root, &mut graphs)
                        .ok_or("Request cancelled")?;
                    live = &program.live;
                    Some(program.scope(self))
                }
            } else {
                None
            };
            let next = std::sync::atomic::AtomicUsize::new(0);
            let run = || -> Checked<Vec<(usize, Vec<Location>)>> {
                let mut parser = crate::parser();
                let mut local_graphs = crate::world::SearchGraphs::default();
                let mut answers = Vec::new();
                while let Some(&i) =
                    group.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    if self.cancelled() {
                        return Err("Request cancelled");
                    }
                    let (uri, text, predicate, ref offsets, guarded) = jobs[i];
                    let standalone;
                    let context = if let Some(context) = &shared {
                        context
                    } else {
                        let context = self.reachable_in(uri, &mut local_graphs);
                        let nested = self.is_template(uri)
                            && symbol.targets.iter().any(|t| self.is_template(&t.uri));
                        if !sdk
                            && !nested
                            && !context
                                .iter()
                                .any(|(path, _)| symbol.targets.iter().any(|t| t.uri == *path))
                        {
                            continue;
                        }
                        standalone = context;
                        &standalone
                    };
                    let mut candidates = offsets.clone();
                    answers.push((i, Vec::new()));
                    let hits = &mut answers.last_mut().unwrap().1;
                    if !sdk
                        && !guarded
                        && new_name.is_none()
                        && !symbol.local
                        && !self.workspace.open.contains_key(uri)
                    {
                        let source = &self.workspace.sources[uri];
                        if candidates.iter().any(|&b| source.class_call(b).is_some()) {
                            // No source nodes are read here. Scope and spelling come
                            // from the disk index and targets from current imports.
                            let mut env =
                                self.analysis_in(uri, query, context.clone(), live, false);
                            if shared.is_none() {
                                env.use_owners(owners);
                            }
                            let mut possible = std::collections::HashMap::new();
                            candidates.retain(|&b| {
                                let Some((scope, recv)) = source.class_call(b) else {
                                    return true;
                                };
                                *possible
                                    .entry((scope, recv))
                                    .or_insert_with(|| env.class_candidate(symbol, scope, recv))
                            });
                            if candidates.is_empty() {
                                continue;
                            }
                        }
                    }
                    let file = ReferenceFile {
                        index: context.iter().find(|(p, _)| *p == uri).map(|f| f.1),
                        imports: &|path| self.imports(uri, path),
                    };
                    let scan = |doc: &Document,
                                candidates: &[usize],
                                hits: &mut Vec<Location>|
                     -> Checked<bool> {
                        // Raw offsets include markup, escaped tags and ECR comments.
                        // None can capture a local, so avoid discovering their renderers.
                        if symbol.local
                            && doc.template.is_some()
                            && !candidates.iter().any(|&at| doc.in_code(at))
                        {
                            return Ok(true);
                        }
                        let mut analysis =
                            self.analysis_in(uri, doc, context.clone(), live, new_name.is_some());
                        if shared.is_none() && !symbol.local && analysis.program.files.len() > 32 {
                            analysis.use_owners(owners);
                        }
                        if let Some(new) = predicate {
                            analysis.check_predicates(&symbol.name, new)?;
                        }
                        let projection = analysis
                            .scan_references(&file, symbol, candidates, sdk, new_name, hits)?;
                        Ok(projection.is_complete())
                    };
                    let full;
                    let selected;
                    let (raw, view) = if let Some(file) = self.workspace.open.get(uri) {
                        let view = if new_name.is_none() {
                            file.view(self.target(uri))
                        } else {
                            None
                        };
                        (&file.doc, view)
                    } else {
                        if new_name.is_none()
                            && !guarded
                            && let Some(doc) =
                                self.workspace.sources[uri].project(&mut parser, &candidates)
                        {
                            let start = hits.len();
                            if scan(&doc, &candidates, hits)? {
                                continue;
                            }
                            hits.truncate(start);
                        }
                        full = if new_name.is_none() && !guarded {
                            self.workspace.sources[uri].document(&mut parser)
                        } else if self.is_template(uri) {
                            Document::new_ecr(&mut parser, text.to_owned(), 0)
                        } else {
                            Document::new(&mut parser, text.to_owned(), 0)
                        };
                        selected = if new_name.is_none() && guarded {
                            crate::world::View::select(self.target(uri), &full)
                        } else {
                            None
                        };
                        (&full, selected.as_ref())
                    };
                    if sdk && let Some(view) = view {
                        // A live guard expression is only present in the raw tree.
                        for byte in &candidates {
                            if let Some(doc) = view.document_at(raw, *byte) {
                                scan(doc, std::slice::from_ref(byte), hits)?;
                            }
                        }
                    } else {
                        scan(view.map_or(raw, |v| &v.doc), &candidates, hits)?;
                    }
                }
                Ok(answers)
            };
            let answers = if threads == 1 || group.len() < 24 {
                run()?
            } else {
                std::thread::scope(|scope| -> Checked<_> {
                    let mut work = Vec::new();
                    for _ in 1..threads {
                        if let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope, run) {
                            work.push(worker);
                        }
                    }
                    let mut answers = run()?;
                    for worker in work {
                        answers.extend(worker.join().unwrap()?);
                    }
                    Ok(answers)
                })?
            };
            for (i, hits) in answers {
                if new_name.is_some() && checked[i] > 0 {
                    if results[i] != hits {
                        return Err("The reference binds differently across programs");
                    }
                } else {
                    results[i].extend(hits);
                }
                checked[i] += 1;
            }
        }
        let mut hits = Vec::new();
        for (i, mut found) in results.into_iter().enumerate() {
            if found.is_empty() {
                continue;
            }
            if new_name.is_some()
                && expected[i] > 0
                && (checked[i] != expected[i] || !self.certain_program(jobs[i].0))
            {
                return Err("Cannot verify a shared reference in every program");
            }
            if new_name.is_none() && expected[i] > 1 {
                found.sort_by_key(|hit| {
                    (
                        hit.range.start.line,
                        hit.range.start.character,
                        hit.range.end.line,
                        hit.range.end.character,
                    )
                });
                found.dedup();
            }
            hits.extend(found);
        }
        if threads > 1 {
            hits.sort_by(|a, b| a.uri.cmp(&b.uri));
        }
        if include_declaration {
            for target in &symbol.targets {
                if !hits.contains(target) {
                    hits.push(target.clone());
                }
            }
        }
        Ok(hits)
    }

    // Cursor movement must not start a workspace search. Resolve only matching
    // tokens in this buffer against the same bindings as find references.
    pub fn highlights(&self, uri: &str, byte: usize) -> Vec<microlite_ide::Highlight> {
        let Some(file) = self
            .open_file(uri)
            .filter(|f| f.doc.text.is_char_boundary(byte))
        else {
            return vec![];
        };
        let view = file.view(self.target(uri));
        let Some(doc) = view.map_or(Some(&file.doc), |v| v.document_at(&file.doc, byte)) else {
            return vec![];
        };
        microlite_ide::reference_highlights(
            &self.analysis(uri, doc),
            byte,
            &ReferenceFile {
                index: self.index(uri),
                imports: &|path| self.imports(uri, path),
            },
        )
    }

    #[cfg(test)]
    fn references(&mut self, uri: &str, byte: usize, include: bool) -> Value {
        self.with_references(uri, byte, include, |items| json!(items))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn declaration_references(
        &mut self,
        id: &crate::index::SymbolId,
        include: bool,
    ) -> Checked<Vec<Location>> {
        let uri = id.uri();
        self.prepare_live(uri).map_err(|_| "Request cancelled")?;
        let doc = &self
            .workspace
            .open
            .get(uri)
            .ok_or("Document is not open")?
            .doc;
        let d = self
            .index(uri)
            .and_then(|index| index.declarations.iter().find(|d| id.matches(uri, d)))
            .ok_or("Declaration is no longer available")?;
        let symbol = Symbol {
            declaration: Some(id.clone()),
            name: d.name.clone(),
            range: d.selection,
            targets: vec![Location::new(uri, d.selection)],
            local: false,
        };
        self.search(&symbol, &self.analysis(uri, doc), include, None)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn reference_locations(
        &mut self,
        uri: &str,
        position: crate::document::Position,
        include: bool,
    ) -> Result<Vec<Location>, super::AnalysisError> {
        super::profile::message("textDocument/references", || {
            let doc = &self.live_file(uri)?.doc;
            let byte = doc
                .byte_offset(position)
                .ok_or(super::AnalysisError::InvalidPosition)?;
            let locations = self.with_references(uri, byte, include, <[Location]>::to_vec);
            // Match the LSP request boundary even when a worker was interrupted.
            if self.cancelled() {
                return Err(super::AnalysisError::Cancelled);
            }
            Ok(locations)
        })
    }

    pub fn with_references<T>(
        &mut self,
        uri: &str,
        byte: usize,
        include: bool,
        render: impl FnOnce(&[Location]) -> T,
    ) -> T {
        if let Some(hit) = self
            .memo
            .references
            .iter()
            .find(|r| r.key.uri == uri && r.key.byte == byte && r.key.include == include)
        {
            return render(&hit.value);
        }
        let Some(file) = self
            .workspace
            .open
            .get(uri)
            .filter(|f| f.doc.text.is_char_boundary(byte))
        else {
            return render(&[]);
        };
        let doc = match file.view(self.target(uri)) {
            Some(view) => match view.document_at(&file.doc, byte) {
                Some(doc) => doc,
                None => return render(&[]),
            },
            None => &file.doc,
        };
        let analysis = self.analysis(uri, doc);
        let Some(symbol) = self.selected_symbol(&analysis, byte) else {
            return render(&[]);
        };
        if symbol.targets.is_empty() {
            return render(&[]);
        }
        if let Some(hit) = self.memo.references.iter().find(|r| {
            let cached = &r.key.symbol;
            r.key.include == include
                && cached.name == symbol.name
                && cached.local == symbol.local
                && cached.declaration == symbol.declaration
                && cached.targets == symbol.targets
        }) {
            return render(&hit.value);
        }
        let Ok(hits) = self.search(&symbol, &analysis, include, None) else {
            // Interrupted searches must never cache a partial or empty result.
            return render(&[]);
        };
        let result = render(&hits);
        // Charge the whole cache, so a large list can use free space while
        // preserving the original 2 MiB ceiling.
        const LIMIT: usize = 2 * 1024 * 1024;
        let entry = self.memo.revisions.memo(
            ReferenceKey {
                uri: uri.to_owned(),
                byte,
                include,
                symbol,
            },
            hits.into_boxed_slice(),
        );
        if entry.size() <= LIMIT {
            let mut used = self
                .memo
                .references
                .iter()
                .map(CachedReferences::size)
                .sum::<usize>()
                + entry.size();
            while self.memo.references.len() >= 32 || used > LIMIT {
                used -= self.memo.references.pop_front().unwrap().size();
            }
            self.memo.references.push_back(entry);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_large_reference_lists_only_for_the_same_binding_and_mode() {
        let mut server = AnalysisHost::default();
        let text = format!(
            "def act(n : Int32); end\ndef act(n : String); end\nact(1)\nact(2)\nact(\"s\")\n{}",
            "act(3)\n".repeat(16)
        );
        // Use long paths to exceed 64 KiB without a large syntax tree.
        let uri = format!("file:///app/{}main.cr", "x".repeat(4096));
        server.test_open(&uri, 1, &text);
        let at = |needle: &str| text.find(needle).unwrap();
        let first = server.references(&uri, at("act(1)"), false);
        assert_eq!(first.as_array().unwrap().len(), 18);
        assert_eq!(server.references(&uri, at("act(2)"), false), first);
        assert_eq!(server.memo.references.len(), 1);
        assert!(server.memo.references[0].size() > 64 * 1024);
        assert_eq!(
            server
                .references(&uri, at("act(\""), false)
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            server
                .references(&uri, at("act(2)"), true)
                .as_array()
                .unwrap()
                .len(),
            19
        );
        assert_eq!(server.memo.references.len(), 3);
        server.change_text(&uri, 2, "act(1)");
        assert!(server.memo.references.is_empty());
    }
}
