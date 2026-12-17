//! Route host messages and LSP requests to their handlers.
use super::*;

pub(super) type Reply<T = Value> = Result<T, (i32, &'static str)>;
pub(super) const INVALID: (i32, &str) = (-32602, "Invalid parameters");

impl Server {
    pub(super) fn dispatch(&mut self, method: &str, params: &Value) -> Reply {
        match method {
            "microlite/invalidateRuns" => {
                let root = format!(
                    "{}/",
                    params["rootUri"]
                        .as_str()
                        .ok_or(INVALID)?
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
            "microlite/macroInput" => return self.macro_input(params).ok_or(INVALID),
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
                let uri = params["textDocument"]["uri"].as_str().ok_or(INVALID)?;
                let file = self.open.get(uri).ok_or(INVALID)?;
                let byte = file.doc.offset(&params["position"]).ok_or(INVALID)?;
                return Ok(
                    protocol::auto_end(&file.doc, byte, &params["options"]).unwrap_or(Value::Null)
                );
            }
            "workspace/symbol" => {
                return Ok(self.workspace_symbols(params["query"].as_str().ok_or(INVALID)?));
            }
            "microlite/selectEntrypoint" => {
                let root = format!(
                    "{}/",
                    params["rootUri"]
                        .as_str()
                        .ok_or(INVALID)?
                        .trim_end_matches('/')
                );
                let name = params["name"].as_str().ok_or(INVALID)?;
                let project = self
                    .projects
                    .iter_mut()
                    .find(|p| p.root == root)
                    .ok_or(INVALID)?;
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
                return self.expansion_request(method, params).ok_or(INVALID);
            }
            "microlite/indexing" => {
                self.indexing = params["active"].as_bool().ok_or(INVALID)?;
                return Ok(Value::Null);
            }
            "microlite/file" | "microlite/stdlib" => return self.index_file(method, params),
            _ if !method.starts_with("textDocument/") => return Err((-32601, "Unknown method")),
            _ => {}
        }

        let file = &params["textDocument"];
        let uri = file["uri"].as_str().ok_or(INVALID)?;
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
        match method {
            "textDocument/didOpen" => self.did_open(uri, file),
            "textDocument/didChange" => self.did_change(uri, params),
            "textDocument/didClose" => self.did_close(uri),
            "textDocument/diagnostic" => self.diagnostic(uri, params),
            "textDocument/codeAction" => self.code_action(uri, params),
            "textDocument/prepareRename" | "textDocument/rename" => {
                let f = self.open.get(uri).ok_or(INVALID)?;
                let byte = f.doc.offset(&params["position"]).ok_or(INVALID)?;
                let new_name = if method == "textDocument/rename" {
                    Some(params["newName"].as_str().ok_or(INVALID)?)
                } else {
                    None
                };
                self.rename(uri, &f.doc, byte, new_name)
                    .map_err(|reason| (-32803, reason))
            }
            "textDocument/documentHighlight" => {
                let f = self.open.get(uri).ok_or(INVALID)?;
                let byte = f.doc.offset(&params["position"]).ok_or(INVALID)?;
                Ok(self.highlights(uri, byte))
            }
            "textDocument/references" => {
                let f = self.open.get(uri).ok_or(INVALID)?;
                let byte = f.doc.offset(&params["position"]).ok_or(INVALID)?;
                let include = params["context"]["includeDeclaration"]
                    .as_bool()
                    .ok_or(INVALID)?;
                Ok(self.references(uri, byte, include))
            }
            "textDocument/documentLink" => {
                let file = self.open.get(uri).ok_or(INVALID)?;
                let doc = file
                    .view(self.target(uri))
                    .map_or(&file.doc, |view| &view.doc);
                Ok(self.require_links(uri, doc))
            }
            "textDocument/foldingRange" => {
                let f = self.open.get(uri).ok_or(INVALID)?;
                Ok(protocol::folding(&f.doc))
            }
            "textDocument/selectionRange" => {
                let f = self.open.get(uri).ok_or(INVALID)?;
                protocol::selection(&f.doc, &params["positions"]).ok_or(INVALID)
            }
            "textDocument/documentSymbol" => {
                let f = self.open.get(uri).ok_or(INVALID)?;
                Ok(f.index.symbols())
            }
            "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/typeDefinition"
            | "textDocument/implementation"
            | "textDocument/completion"
            | "textDocument/signatureHelp"
            | "textDocument/inlayHint" => self.query(method, uri, params),
            _ => Err((-32601, "Unknown method")),
        }
    }
}
