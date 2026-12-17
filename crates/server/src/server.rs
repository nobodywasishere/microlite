mod expansions;
mod inputs;
#[cfg(test)]
mod project;
mod protocol;
mod references;
mod requires;
mod symbols;
use crate::occurrences::{Source, Spellings};
use crate::world::{MethodEvidence, OpenFile, Scope, SearchGraphs, Snapshot};
use crate::{
    analysis::Analysis,
    document::Document,
    index::Index,
    project::{Project, ProjectImports},
};
pub use protocol::{DocumentExt, SpanExt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
pub use symbols::IndexExt;
use tree_sitter::Parser;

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

pub struct Server {
    // Only the initial on-disk indexes share a permanent table. A replacement
    // owns its generation so discarded edits and saves can release their IDs.
    paths: crate::types::Interner,
    inputs: Mutex<inputs::Cache>,
    types: Option<crate::analysis::inference::CachedTypes>,
    references: VecDeque<references::CachedReferences>,
    parser: Parser,
    compact_unknowns: bool,
    expansions: expansions::Expansions,
    live: crate::macros::Live,
    sdk: crate::macros::Live,
    previous_sdk: Option<Box<PreviousSdk>>,
    pub(crate) macro_api: crate::analysis::macro_api::MacroApi,
    // Only project entrypoints and SDK preludes are shared. Keep URIs, never
    // borrowed or stale indexes. A leaf file's own graph is short lived.
    graphs: Mutex<BTreeMap<(String, String), CachedGraph>>,
    pub(crate) projects: Vec<Project>,
    // Retain workspace text for on-demand reference searches, never SDK trees.
    pub(crate) sources: BTreeMap<String, Source>,
    pub(crate) spellings: Spellings,
    pub(crate) indexing: bool,
    pub(crate) disk: BTreeMap<String, Index>,
    pub(crate) stdlib_root: Option<String>,
    pub(crate) default_target: crate::target::Target,
    pub(crate) open: BTreeMap<String, OpenFile>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            paths: Default::default(),
            inputs: Default::default(),
            types: None,
            references: VecDeque::new(),
            parser: crate::parser(),
            compact_unknowns: true,
            expansions: expansions::Expansions::default(),
            live: Default::default(),
            sdk: Default::default(),
            previous_sdk: None,
            macro_api: Default::default(),
            graphs: Mutex::default(),
            projects: vec![],
            sources: BTreeMap::new(),
            spellings: Spellings::default(),
            indexing: false,
            disk: BTreeMap::new(),
            stdlib_root: None,
            default_target: crate::target::Target::detect(&Value::Null, vec![], None),
            open: BTreeMap::new(),
        }
    }
}

impl Server {
    pub fn request(&mut self, message: Value) -> Option<Value> {
        let method = message["method"].as_str()?;
        let params = &message["params"];
        let response = self.dispatch(method, params);
        let id = message.get("id")?;
        Some(match response {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, reason)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":reason}})
            }
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_versions(&self) -> impl Iterator<Item = (&str, i64)> {
        self.open
            .iter()
            .map(|(uri, file)| (uri.as_str(), file.doc.version))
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
        let before = self.open.get(uri).map(|f| f.doc.version);
        self.dispatch(method, params).ok()?;
        let after = self.open.get(uri).map(|f| f.doc.version);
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

    fn dispatch(&mut self, method: &str, params: &Value) -> Result<Value, (i32, &'static str)> {
        let invalid = (-32602, "Invalid parameters");
        match method {
            "microlite/invalidateRuns" => {
                let root = format!(
                    "{}/",
                    params["rootUri"]
                        .as_str()
                        .ok_or(invalid)?
                        .trim_end_matches('/')
                );
                let changed = self.inputs.get_mut().unwrap().invalidate_runs(Some(&root));
                if changed {
                    self.invalidate_expansions(&root);
                    self.clear_program();
                }
                return Ok(Value::Bool(changed));
            }
            "microlite/macroRequests" => return Ok(self.inputs.get_mut().unwrap().drain()),
            "microlite/macroInput" => return self.macro_input(params).ok_or(invalid),
            "initialize" => {
                self.inputs.get_mut().unwrap().reset(None);
                self.clear_program();
                self.expansions = expansions::Expansions::default();
                self.sdk = Default::default();
                self.projects = Project::folders(params);
                self.compact_unknowns = params["initializationOptions"]["compactUnknowns"]
                    .as_bool()
                    .unwrap_or(true);
                self.default_target = crate::target::Target::detect(params, vec![], None);
                return Ok(json!({
                    "capabilities":{"textDocumentSync":1,"definitionProvider":true,"typeDefinitionProvider":true,"implementationProvider":true,"referencesProvider":true,
                        "documentHighlightProvider":true,"documentLinkProvider":{},
                        "renameProvider":{"prepareProvider":true},"hoverProvider":true,
                        "foldingRangeProvider":true,"selectionRangeProvider":true,
                        "workspaceSymbolProvider":true,"documentSymbolProvider":true,"inlayHintProvider":true,
                        "diagnosticProvider":{"interFileDependencies":true,"workspaceDiagnostics":false},
                        "codeActionProvider":{"codeActionKinds":["quickfix"]},
                        "signatureHelpProvider":{"triggerCharacters":["(",",",":"],"retriggerCharacters":[")"]},"completionProvider":{"triggerCharacters":[".",":","\"","/","@"]}},
                    "serverInfo":{"name":"Microlite","version":env!("CARGO_PKG_VERSION")}
                }));
            }
            "initialized" | "shutdown" | "exit" => return Ok(Value::Null),
            "microlite/autoEnd" => {
                let uri = params["textDocument"]["uri"].as_str().ok_or(invalid)?;
                let file = self.open.get(uri).ok_or(invalid)?;
                let byte = file.doc.offset(&params["position"]).ok_or(invalid)?;
                return Ok(
                    protocol::auto_end(&file.doc, byte, &params["options"]).unwrap_or(Value::Null)
                );
            }
            "workspace/symbol" => {
                return Ok(self.workspace_symbols(params["query"].as_str().ok_or(invalid)?));
            }
            "microlite/selectEntrypoint" => {
                let root = format!(
                    "{}/",
                    params["rootUri"]
                        .as_str()
                        .ok_or(invalid)?
                        .trim_end_matches('/')
                );
                let name = params["name"].as_str().ok_or(invalid)?;
                let project = self
                    .projects
                    .iter_mut()
                    .find(|p| p.root == root)
                    .ok_or(invalid)?;
                project.select(name).ok_or((-32602, "Unknown entrypoint"))?;
                self.inputs.get_mut().unwrap().reset(Some(&root));
                for (uri, file) in &mut self.open {
                    if uri.starts_with(&root) {
                        file.view.take();
                    }
                }
                self.invalidate_expansions(&root);
                self.clear_program();
                self.sdk = Default::default();
                return Ok(Value::Bool(true));
            }
            "microlite/beginExpansions" | "microlite/expansions" => {
                return self.expansion_request(method, params).ok_or(invalid);
            }
            "microlite/indexing" => {
                self.indexing = params["active"].as_bool().ok_or(invalid)?;
                return Ok(Value::Null);
            }
            "microlite/file" | "microlite/stdlib" => {
                let uri = params["uri"].as_str().ok_or(invalid)?;
                if method == "microlite/file"
                    && params["text"].as_str().is_some_and(|text| {
                        self.sources.get(uri).is_some_and(|last| last.text == *text)
                    })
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
                                    include_str!("../../../stdlib.txt")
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
                    _ => return Err(invalid),
                }
                return Ok(Value::Null);
            }
            _ if !method.starts_with("textDocument/") => return Err((-32601, "Unknown method")),
            _ => {}
        }

        let file = &params["textDocument"];
        let uri = file["uri"].as_str().ok_or(invalid)?;
        if matches!(
            method,
            "textDocument/hover"
                | "textDocument/definition"
                | "textDocument/typeDefinition"
                | "textDocument/implementation"
                | "textDocument/completion"
                | "textDocument/signatureHelp"
                | "textDocument/inlayHint"
                | "textDocument/prepareRename"
                | "textDocument/rename"
                | "textDocument/documentHighlight"
                | "textDocument/references"
        ) && self.open.contains_key(uri)
        {
            self.prepare_live(uri);
        }
        let sdk_file = self
            .stdlib_root
            .as_ref()
            .is_some_and(|root| uri.starts_with(root));
        let version = || file["version"].as_i64().ok_or(invalid);
        match method {
            "textDocument/didOpen" => {
                let text = file["text"].as_str().ok_or(invalid)?.to_owned();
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
            }
            "textDocument/didChange" => {
                let f = self.open.get_mut(uri).ok_or(invalid)?;
                let version = version()?;
                if version > f.doc.version {
                    let change = params["contentChanges"]
                        .as_array()
                        .and_then(|v| v.last())
                        .ok_or(invalid)?;
                    if change.get("range").is_some() {
                        return Err(invalid);
                    }
                    f.doc.change(
                        &mut self.parser,
                        change["text"].as_str().ok_or(invalid)?.to_owned(),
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
                        || (!next.uncertain_requires.is_empty() && (f.doc.text.contains("read_file") || f.doc.text.contains("file_exists?")))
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
                    } else if sdk_file && let Some(graph) = self.sdk.displaced(uri, &f.index, &next)
                    {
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
            "textDocument/didClose" => {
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
            }
            "textDocument/diagnostic" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                if self.indexing || params["syntaxOnly"] == true {
                    return Ok(protocol::report(&crate::diagnostics::report(&f.doc, None)));
                }
                if let Some(report) = f.report.get() {
                    return Ok(protocol::report(report));
                }
                self.prepare_live(uri);
                let f = &self.open[uri];
                let view = f.view(self.target(uri));
                let doc = view.map_or(&f.doc, |v| &v.doc);
                let saved = self.types.take();
                let mut graph = SearchGraphs::default();
                let files = self.reachable_in(uri, &mut graph);
                let mut analysis = self.analysis_in(uri, doc, files, false);
                if !graph.incomplete && doc.template.is_none() {
                    analysis.method_evidence = self.method_evidence(uri, &analysis.files);
                }
                if view.is_none() && doc.template.is_none() {
                    analysis.restore_types(saved);
                }
                let report = crate::diagnostics::report(&f.doc, Some(&analysis));
                let response = protocol::report(&report);
                if !analysis.exhausted() {
                    let _ = f.report.set(report);
                }
                if view.is_none() {
                    self.types = analysis.into_cached_types();
                }
                return Ok(response);
            }
            "textDocument/codeAction" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                let start = f.doc.offset(&params["range"]["start"]).ok_or(invalid)?;
                let end = f.doc.offset(&params["range"]["end"]).ok_or(invalid)?;
                if start > end {
                    return Err(invalid);
                }
                if let Some(only) = params["context"].get("only")
                    && !only
                        .as_array()
                        .ok_or(invalid)?
                        .iter()
                        .any(|kind| kind == "quickfix" || kind == "")
                {
                    return Ok(json!([]));
                }
                let fixes = crate::diagnostics::actions(&f.doc, start, end);
                return Ok(protocol::actions(uri, f.doc.version, fixes));
            }
            "textDocument/prepareRename" | "textDocument/rename" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                let byte = f.doc.offset(&params["position"]).ok_or(invalid)?;
                let new_name = if method == "textDocument/rename" {
                    Some(params["newName"].as_str().ok_or(invalid)?)
                } else {
                    None
                };
                return self
                    .rename(uri, &f.doc, byte, new_name)
                    .map_err(|reason| (-32803, reason));
            }
            "textDocument/documentHighlight" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                let byte = f.doc.offset(&params["position"]).ok_or(invalid)?;
                return Ok(self.highlights(uri, byte));
            }
            "textDocument/references" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                let byte = f.doc.offset(&params["position"]).ok_or(invalid)?;
                let include = params["context"]["includeDeclaration"]
                    .as_bool()
                    .ok_or(invalid)?;
                return Ok(self.references(uri, byte, include));
            }
            "textDocument/documentLink" => {
                let file = self.open.get(uri).ok_or(invalid)?;
                let doc = file
                    .view(self.target(uri))
                    .map_or(&file.doc, |view| &view.doc);
                return Ok(self.require_links(uri, doc));
            }
            "textDocument/foldingRange" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                return Ok(protocol::folding(&f.doc));
            }
            "textDocument/selectionRange" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                return protocol::selection(&f.doc, &params["positions"]).ok_or(invalid);
            }
            "textDocument/documentSymbol" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                return Ok(f.index.symbols());
            }
            "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/typeDefinition"
            | "textDocument/implementation"
            | "textDocument/completion"
            | "textDocument/signatureHelp"
            | "textDocument/inlayHint" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                let view = f.view(self.target(uri));
                // Display preferences are per request. They never change
                // the selected program or invalidate live macro expansion.
                let compact = params["compactUnknowns"]
                    .as_bool()
                    .unwrap_or(self.compact_unknowns);
                let (doc, start, end) = if method == "textDocument/inlayHint" {
                    let doc = view.map_or(&f.doc, |v| &v.doc);
                    let start = doc.offset(&params["range"]["start"]).ok_or(invalid)?;
                    let end = doc.offset(&params["range"]["end"]).ok_or(invalid)?;
                    if start > end {
                        return Err(invalid);
                    }
                    (doc, start, end)
                } else {
                    let byte = f.doc.offset(&params["position"]).ok_or(invalid)?;
                    let source = view.map_or(Some(&f.doc), |v| v.document_at(&f.doc, byte));
                    let Some(doc) = source.filter(|doc| doc.in_code(byte)) else {
                        return Ok(match method {
                            "textDocument/definition"
                            | "textDocument/typeDefinition"
                            | "textDocument/implementation"
                            | "textDocument/completion" => json!([]),
                            _ => Value::Null,
                        });
                    };
                    if method == "textDocument/completion"
                        && let Some(items) = self.require_completion(uri, doc, byte)
                    {
                        return Ok(items);
                    }
                    (doc, byte, byte)
                };

                let saved = self.types.take();
                let mut analysis = self.analysis(uri, doc);
                analysis.compact_unknowns = compact;
                if view.is_none() && doc.template.is_none() {
                    analysis.restore_types(saved);
                }
                let result = match method {
                    "textDocument/inlayHint" => {
                        protocol::inlay_hints(microlite_ide::inlay_hints(&analysis, start, end))
                    }
                    "textDocument/signatureHelp" => {
                        protocol::signature_help(microlite_ide::signature_help(&analysis, start))
                    }
                    "textDocument/hover" => protocol::hover(microlite_ide::hover(&analysis, start)),
                    "textDocument/implementation" => {
                        protocol::locations(&microlite_ide::implementation(&mut analysis, start))
                    }
                    "textDocument/typeDefinition" => {
                        protocol::locations(&microlite_ide::type_definition(&mut analysis, start))
                    }
                    "textDocument/definition" => protocol::locations(&microlite_ide::definition(
                        &mut analysis,
                        start,
                        |uri, path| self.imports(uri, path),
                    )),
                    _ => protocol::completion(microlite_ide::completion(&mut analysis, start)),
                };
                if view.is_none() {
                    self.types = analysis.into_cached_types();
                }
                return Ok(result);
            }
            _ => return Err((-32601, "Unknown method")),
        }
        Ok(Value::Null)
    }

    fn snapshot(&self) -> Snapshot<'_> {
        Snapshot {
            open: &self.open,
            disk: &self.disk,
            sources: &self.sources,
            spellings: &self.spellings,
            projects: &self.projects,
            stdlib_root: self.stdlib_root.as_deref(),
        }
    }

    pub(crate) fn is_template(&self, uri: &str) -> bool {
        self.snapshot().is_template(uri)
    }

    fn parse_as_template(&self, uri: &str, language: &Value, text: &str) -> bool {
        if uri.ends_with(".ecr") || matches!(language.as_str(), Some("html.ecr" | "ecr")) {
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

    fn matches_disk(&self, uri: &str, doc: &Document) -> bool {
        self.sources
            .get(uri)
            .is_some_and(|s| s.template == doc.template.is_some() && s.text == doc.text)
    }

    pub(crate) fn index(&self, uri: &str) -> Option<&Index> {
        self.indexed(uri).map(|(_, index)| index)
    }

    fn sdk_files(&self, uri: &str, root: &str) -> Scope<'_> {
        self.reachable(uri)
            .into_iter()
            .filter(|(path, _)| path.starts_with(root))
            .collect()
    }

    pub(crate) fn target(&self, uri: &str) -> &crate::target::Target {
        Project::find(&self.projects, uri).map_or(&self.default_target, |p| &p.program().target)
    }

    // The optional native reflection host must use the same selection as
    // analysis. Its installed compiler cannot impersonate a pinned version.
    pub fn reflection_inputs(&self, root_uri: &str) -> Option<(Option<&str>, &[String])> {
        let root = root_uri.trim_end_matches('/');
        let p = self
            .projects
            .iter()
            .find(|p| p.root.trim_end_matches('/') == root)?
            .program();
        if p.target.crystal_version.is_some() {
            return None;
        }
        Some((p.entries.first()?.strip_prefix("./"), &p.target.flags))
    }

    pub(crate) fn analysis<'a>(&'a self, uri: &'a str, doc: &'a Document) -> Analysis<'a> {
        self.analysis_in(uri, doc, self.reachable(uri), false)
    }

    pub(crate) fn analysis_in<'a>(
        &'a self,
        uri: &'a str,
        doc: &'a Document,
        files: Scope<'a>,
        renaming: bool,
    ) -> Analysis<'a> {
        let mut analysis = Analysis::new(uri, doc, files, self.target(uri));
        analysis.use_program(&self.live);
        analysis.prepare_request(
            &self.snapshot(),
            self.inputs_for(uri),
            &self.macro_api,
            renaming,
        );
        analysis
    }

    // Lookup uses the first require of each file. Reversing that order
    // visits shared dependencies too late for some consumers. Schedule
    // expansion on DFS exit, leaving declaration and lookup IDs intact.
    fn macro_order(&self, uri: &str, files: &Scope<'_>, cached: Option<&str>) -> Vec<usize> {
        let project = Project::find(&self.projects, uri);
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

    fn prepare_live(&mut self, uri: &str) {
        let target = Project::find(&self.projects, uri)
            .map_or(&self.default_target, |p| &p.program().target);
        if self.live.matches(&self.reachable(uri), target) {
            return;
        }
        self.live = Default::default();
        // SDK declarations depend only on SDK inputs and target flags.
        // An ordinary keystroke should never re-expand the entire prelude.
        let sdk = self.stdlib_root.as_deref();
        if let Some(root) = sdk
            && !self.sdk.matches(&self.sdk_files(uri, root), target)
        {
            let outgoing = std::mem::take(&mut self.sdk);
            let mut previous = self.previous_sdk.take();
            let files = self.sdk_files(uri, root);
            if let Some(saved) = previous
                .take_if(|saved| saved.edit.is_none() && saved.graph.matches(&files, target))
            {
                self.sdk = saved.graph;
            } else {
                // Prefer the larger entrypoint graph through a sequence of
                // detached files. Drop the other before building a new one.
                if outgoing.file_count() > files.len()
                    && previous
                        .as_ref()
                        .is_none_or(|saved| outgoing.file_count() > saved.graph.file_count())
                {
                    previous = Some(Box::new(PreviousSdk {
                        graph: outgoing,
                        edit: None,
                    }));
                } else {
                    drop(outgoing);
                }
                self.sdk = crate::macros::Live::collect_with(
                    &files,
                    target,
                    None,
                    self.macro_order(uri, &files, None),
                );
                self.previous_sdk = previous;
            }
        }
        let files = self.reachable(uri);
        self.live = crate::macros::Live::collect_with(
            &files,
            target,
            self.inputs_for(uri),
            self.macro_order(uri, &files, sdk),
        );
        self.clear_queries();
    }

    fn indexed(&self, path: &str) -> Option<(&str, &Index)> {
        if let Some(pair) = self.live.get(path).or_else(|| self.sdk.get(path)) {
            return Some(pair);
        }
        if let Some(pair) = self.expanded_index(path) {
            return Some(pair);
        }
        self.open
            .get_key_value(path)
            .map(|(uri, file)| (uri.as_str(), &file.index))
            .or_else(|| {
                self.disk
                    .get_key_value(path)
                    .map(|(uri, index)| (uri.as_str(), index))
            })
    }

    // Unsupported load paths can reopen any type. Literal alternatives
    // behind an unknown guard only veto the owners they could change.
    fn method_evidence<'a>(&'a self, uri: &str, files: &Scope<'a>) -> Option<MethodEvidence<'a>> {
        if !self.live.complete_for("") || !self.sdk.complete_for("") {
            return None;
        }
        let project = Project::find(&self.projects, uri)?;
        let target = &project.program().target;
        target.arch?;
        target.os?;
        let project = Some(project);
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
            live: &self.live,
            sdk: &self.sdk,
            possible: self.live.possible(&self.sdk, files, &alternatives)?,
        })
    }

    fn input_imports(&self, uri: &str, index: &Index) -> Option<Vec<String>> {
        if index.uncertain_requires.is_empty() {
            return None;
        }
        let inputs = self.inputs_for(uri)?;
        let open = self.open.get(uri);
        let text = open
            .map(|f| &f.doc.text)
            .or_else(|| self.sources.get(uri).map(|s| &s.text))?;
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
        let mut pending: Vec<_> = self.indexed(root).into_iter().collect();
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
        let paths = (key.0.to_owned(), key.1.clone());
        let cached = self.graphs.lock().unwrap().get(&paths).map(|entry| {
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
            self.graphs.lock().unwrap().insert(
                paths,
                CachedGraph {
                    paths: files.iter().map(|(path, _)| (*path).to_owned()).collect(),
                    incomplete: cache.incomplete,
                },
            );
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
        let project = Project::find(&self.projects, uri);
        project
            .and_then(|project| {
                project
                    .program()
                    .entries
                    .iter()
                    .filter_map(|entry| {
                        if entry.starts_with("./") {
                            self.imports(&project.root, entry)
                                .into_iter()
                                .next()
                                .filter(|uri| uri.starts_with(&project.root))
                        } else {
                            self.index(entry).map(|_| entry.clone())
                        }
                    })
                    .map(|entry| self.shared_graph(entry, Some(project), cache))
                    .find(|files| implicit_member || files.iter().any(|(path, _)| *path == uri))
            })
            .unwrap_or_else(|| {
                cache.incomplete = true;
                self.graph(uri, project, cache)
            })
    }

    pub(crate) fn reachable_in<'a>(&'a self, uri: &str, cache: &mut SearchGraphs<'a>) -> Scope<'a> {
        let template = self.is_template(uri);
        let project = Project::find(&self.projects, uri);
        let prelude = self.stdlib_root.as_ref().and_then(|root| {
            let path = format!("{root}prelude.cr");
            self.index(&path)?;
            Some(self.shared_graph(path, project, cache))
        });
        // A project can provide its own SDK. Files imported only by its
        // prelude belong to the same program as explicit imports. Starting
        // at each such leaf would reorder the graph and invalidate macros.
        cache.incomplete |= prelude.is_none();
        let in_prelude = project
            .zip(self.stdlib_root.as_ref())
            .is_some_and(|(p, root)| root.starts_with(&p.root) && uri.starts_with(root))
            && prelude
                .as_ref()
                .is_some_and(|files| files.iter().any(|(path, _)| *path == uri));
        let mut files = self.program_files(uri, template || in_prelude, cache);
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
        if let Some(root) = &self.stdlib_root {
            let implicit = prelude.unwrap_or_else(|| {
                // Small SDK fixtures and incomplete installations can lack a prelude.
                include_str!("../../../stdlib.txt")
                    .lines()
                    .filter_map(|name| {
                        let uri = format!("{root}{name}");
                        self.indexed(&uri)
                    })
                    .collect()
            });
            let mut seen: HashSet<_> = files.iter().map(|(uri, _)| *uri).collect();
            files.extend(
                implicit
                    .into_iter()
                    .filter(|(uri, index)| !index.skipped(project) && seen.insert(*uri)),
            );
        }
        files
    }
}

#[cfg(test)]
mod expression_cache {
    use super::*;

    const MAIN: &str = "file:///app/main.cr";
    const LIB: &str = "file:///app/lib.cr";

    fn rpc(server: &mut Server, method: &str, params: Value) -> Value {
        let reply = server
            .request(json!({"id":1,"method":method,"params":params}))
            .unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }

    fn open(server: &mut Server, uri: &str, text: &str) {
        rpc(
            server,
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"text":text,"version":1}}),
        );
    }

    fn hover(server: &mut Server) -> Value {
        rpc(
            server,
            "textDocument/hover",
            json!({"textDocument":{"uri":MAIN},"position":{"line":2,"character":2}}),
        )["contents"]["value"]
            .clone()
    }

    #[test]
    fn indexed_paths_survive_edits_and_are_local_to_one_server() {
        let mut s = Server::default();
        let class = "class Shop::Item\n  def price; 1; end\nend";
        rpc(&mut s, "microlite/file", json!({"uri": LIB,"text": class}));
        let id = s.paths.lookup("Shop::Item").unwrap();
        rpc(&mut s, "microlite/file", json!({"uri": MAIN,"text": class}));
        open(&mut s, MAIN, class);
        let disk = s.disk[LIB].constants.keys().next().unwrap();
        let opened = s.open[MAIN].index.methods.keys().next().unwrap();
        assert!(std::ptr::eq(disk, opened));
        rpc(
            &mut s,
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":MAIN,"version":2},
                "contentChanges":[{"text":format!("class Other; end\n{class}")}]
            }),
        );
        assert_eq!(s.paths.lookup("Shop::Item"), Some(id));
        assert_eq!(s.paths.lookup("Other"), None);
        let changed = &s.open[MAIN].index;
        assert!(changed.constants.contains_key("Other"));
        assert!(changed.methods.contains_key("Shop::Item"));
        assert_eq!(Server::default().paths.lookup("Shop::Item"), None);
    }

    #[test]
    fn only_the_current_edit_and_last_save_retain_their_type_tables() {
        let mut s = Server::default();
        let source = |n| format!("struct Item{n}\nend\ndef id(x : Array(Item{n})); x; end");
        rpc(
            &mut s,
            "microlite/file",
            json!({"uri": MAIN,"text":source(0)}),
        );
        open(&mut s, MAIN, &source(1));
        for n in 2..32 {
            let released = s.open[MAIN].index.paths.release_probe();
            rpc(
                &mut s,
                "textDocument/didChange",
                json!({
                    "textDocument":{"uri":MAIN,"version":n},
                    "contentChanges":[{"text":source(n)}]
                }),
            );
            let name = format!("Item{n}");
            assert!(s.open[MAIN].index.constants.contains_key(&name));
            assert_eq!(s.paths.lookup(&name), None);
            if n % 2 == 0 {
                assert!(released());
                rpc(
                    &mut s,
                    "microlite/file",
                    json!({"uri": MAIN,"text":source(n)}),
                );
            } else {
                assert!(!released(), "a save still references the previous edit");
                rpc(
                    &mut s,
                    "microlite/file",
                    json!({"uri": MAIN,"text":source(0)}),
                );
                assert!(released(), "a replaced save kept the old edit alive");
            }
        }
    }

    #[test]
    fn a_missing_import_new_overload_or_unsaved_dependency_invalidates_the_active_tree() {
        let mut server = Server::default();
        let source = "require \"./lib\"\nanswer = read(1)\nanswer";
        let lib = "def read(value); false; end";
        open(&mut server, MAIN, source);
        assert!(hover(&mut server).is_null());
        assert!(server.types.is_some());
        rpc(&mut server, "microlite/file", json!({"uri":LIB,"text":lib}));
        assert!(server.types.is_none());
        assert_eq!(hover(&mut server), "answer : Bool");
        assert_eq!(hover(&mut server), "answer : Bool");
        open(
            &mut server,
            LIB,
            &format!("{lib}\ndef read(value : Int32); 42; end"),
        );
        assert!(server.types.is_none());
        assert_eq!(hover(&mut server), "answer : Int32");
        let released = server.types.as_ref().unwrap().release_probe();
        assert!(!released());
        rpc(
            &mut server,
            "textDocument/didChange",
            json!({"textDocument":{"uri":LIB,"version":2},
            "contentChanges":[{"text":"def read(value); :ok; end"}]}),
        );
        assert!(server.types.is_none());
        assert!(released());
        assert_eq!(hover(&mut server), "answer : Symbol");
        rpc(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":LIB}}),
        );
        assert_eq!(hover(&mut server), "answer : Bool");
        rpc(
            &mut server,
            "microlite/file",
            json!({"uri":LIB,"text":null}),
        );
        assert!(server.types.is_none());
        assert!(hover(&mut server).is_null());
    }

    #[test]
    fn editing_or_reopening_the_same_document_drops_old_node_identities() {
        let mut server = Server::default();
        let disk = "\nanswer = 1\nanswer";
        rpc(
            &mut server,
            "microlite/file",
            json!({"uri":MAIN,"text":disk}),
        );
        open(&mut server, MAIN, disk);
        assert_eq!(hover(&mut server), "answer : Int32");
        assert!(server.types.is_some());
        rpc(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":MAIN}}),
        );
        assert!(server.types.is_none());
        open(&mut server, MAIN, disk);
        assert_eq!(hover(&mut server), "answer : Int32");
        rpc(
            &mut server,
            "textDocument/didChange",
            json!({"textDocument":{"uri":MAIN,"version":2},
            "contentChanges":[{"text":"\nanswer = true\nanswer"}]}),
        );
        assert!(server.types.is_none());
        assert_eq!(hover(&mut server), "answer : Bool");
    }

    #[test]
    fn conditional_views_and_templates_never_publish_expression_slots() {
        let mut server = Server::default();
        rpc(
            &mut server,
            "initialize",
            json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
                "entrypoints":[{"path":"main.cr","flags":["feature"]}]
            }}]}),
        );
        open(
            &mut server,
            MAIN,
            "{% if flag?(:feature) %}\nanswer = 1\nanswer\n{% end %}",
        );
        assert_eq!(hover(&mut server), "answer : Int32");
        assert!(server.types.is_none());
        let view = "file:///app/view.ecr";
        open(&mut server, view, "<% answer = true %>\n<%= answer %>");
        let result = rpc(
            &mut server,
            "textDocument/hover",
            json!({"textDocument":{"uri":view},"position":{"line":1,"character":6}}),
        );
        assert_eq!(result["contents"]["value"], "answer : Bool");
        assert!(server.types.is_none());
    }

    #[test]
    fn switching_entrypoints_rechecks_unchanged_nodes_against_the_selected_program() {
        let mut server = Server::default();
        rpc(
            &mut server,
            "initialize",
            json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
                "entrypoints":[{"name":"a","path":"a.cr"},{"name":"b","path":"b.cr"}]
            }}]}),
        );
        for (name, value) in [("a", "1"), ("b", "true")] {
            rpc(
                &mut server,
                "microlite/file",
                json!({"uri":format!("file:///app/{name}.cr"),"text":format!("require \"./main\"\ndef source; {value}; end")}),
            );
        }
        open(&mut server, MAIN, "\nanswer = source\nanswer");
        for (name, expected) in [("a", "Int32"), ("b", "Bool"), ("a", "Int32")] {
            rpc(
                &mut server,
                "microlite/selectEntrypoint",
                json!({"rootUri":"file:///app","name":name}),
            );
            assert!(server.types.is_none());
            assert_eq!(hover(&mut server), format!("answer : {expected}"));
            assert!(server.types.is_some());
        }
    }
}
