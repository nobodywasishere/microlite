//! The dispatch table owns the wire names. Document sync and queries share
//! decoding rules, but only the handlers that need the program prepare it.
use super::params::{self, Change, Cursor, DiskFile, Editor, Open, Query, Range, root, uri};
use super::*;

pub(super) type Reply<T = Value> = Result<T, (i32, &'static str)>;
pub(super) const INVALID: (i32, &str) = (-32602, "Invalid parameters");

pub(super) const CANCELLED: (i32, &str) = (-32800, "Request cancelled");

type Handler = fn(&mut Server, &Value) -> Reply;

impl Server {
    // Rename edits every use, so it needs the complete index. The native
    // host holds these requests until indexing ends. Synchronous callers
    // get an error instead.
    pub fn waits_for_index(method: &str) -> bool {
        matches!(method, "textDocument/prepareRename" | "textDocument/rename")
    }

    pub fn is_query(method: &str) -> bool {
        Self::project_query(method).is_some()
            || matches!(
                method,
                "textDocument/onTypeFormatting"
                    | "textDocument/diagnostic"
                    | "textDocument/codeAction"
                    | "textDocument/documentSymbol"
                    | "textDocument/foldingRange"
                    | "textDocument/selectionRange"
                    | "textDocument/prepareRename"
                    | "textDocument/rename"
            )
    }

    pub(super) fn dispatch(&mut self, method: &str, params: &Value) -> Reply {
        let handler: Handler = match method {
            "initialize" => Self::initialize,
            "initialized" | "shutdown" | "exit" => |_, _| Ok(Value::Null),
            "microlite/selectEntrypoint" => {
                |s, p| s.select_entrypoint(root(p)?, p["name"].as_str().ok_or(INVALID)?)
            }
            "microlite/invalidateRuns" => |s, p| s.invalidate_runs(root(p)?),
            "microlite/macroRequests" => |s, _| Ok(s.inputs.get_mut().unwrap().drain()),
            "microlite/macroInput" => |s, p| s.macro_input(p).ok_or(INVALID),
            "microlite/beginExpansions" => |s, p| s.begin_expansions(root(p)?).ok_or(INVALID),
            "microlite/expansions" => |s, p| s.install_expansions(root(p)?, p).ok_or(INVALID),
            "microlite/indexing" => |s, p| {
                if p["active"].as_bool().ok_or(INVALID)? {
                    s.begin_indexing();
                } else {
                    let complete = match p.get("complete") {
                        Some(value) => value.as_bool().ok_or(INVALID)?,
                        None => true,
                    };
                    s.finish_indexing(complete);
                }
                Ok(Value::Null)
            },
            "microlite/file" => |s, p| s.index_file(DiskFile::parse(p, false)?),
            "microlite/stdlib" => |s, p| s.index_file(DiskFile::parse(p, true)?),
            "textDocument/onTypeFormatting" => Self::on_type_formatting,
            "textDocument/didOpen" => |s, p| s.did_open(Open::parse(p)?),
            "textDocument/didChange" => |s, p| s.did_change(Change::parse(p)?),
            "textDocument/didClose" => |s, p| s.did_close(uri(p)?),
            "textDocument/diagnostic" => |s, p| s.diagnostic(uri(p)?, p["syntaxOnly"] == true),
            "textDocument/codeAction" => {
                |s, p| s.code_action(Range::parse(p)?, params::quickfixes(p)?)
            }
            "textDocument/documentSymbol" => |s, p| Ok(s.file(p)?.index.symbols()),
            "textDocument/foldingRange" => |s, p| Ok(protocol::folding(&s.file(p)?.doc)),
            "textDocument/selectionRange" => {
                |s, p| protocol::selection(&s.file(p)?.doc, &p["positions"]).ok_or(INVALID)
            }
            "textDocument/prepareRename" | "textDocument/rename"
                if self.index_state != IndexState::Ready =>
            {
                return Err((-32803, "Rename requires a complete workspace index"));
            }
            "textDocument/prepareRename" => |s, p| {
                let at = s.cursor(p)?;
                s.rename_at(at, None)
            },
            "textDocument/rename" => |s, p| {
                let at = s.cursor(p)?;
                s.rename_at(at, Some(p["newName"].as_str().ok_or(INVALID)?))
            },
            _ => {
                let Some(query) = Self::project_query(method) else {
                    if method.starts_with("textDocument/") {
                        uri(params)?;
                    }
                    return Err((-32601, "Unknown method"));
                };
                // Answer from the files indexed so far. Clients refresh
                // hints and diagnostics once indexing finishes.
                query
            }
        };
        handler(self, params)
    }

    fn project_query(method: &str) -> Option<Handler> {
        Some(match method {
            "workspace/symbol" => {
                |s, p| Ok(s.workspace_symbols(p["query"].as_str().ok_or(INVALID)?))
            }
            "textDocument/documentLink" => |s, p| s.document_links(uri(p)?),
            "textDocument/documentHighlight" => |s, p| {
                let Cursor { uri, byte } = s.cursor(p)?;
                Ok(s.highlights(uri, byte))
            },
            "textDocument/references" => |s, p| {
                let Cursor { uri, byte } = s.cursor(p)?;
                let include = p["context"]["includeDeclaration"]
                    .as_bool()
                    .ok_or(INVALID)?;
                Ok(s.references(uri, byte, include))
            },
            "textDocument/hover" => |s, p| s.editor(p, Query::Hover),
            "textDocument/definition" => |s, p| s.editor(p, Query::Definition),
            "textDocument/typeDefinition" => |s, p| s.editor(p, Query::TypeDefinition),
            "textDocument/implementation" => |s, p| s.editor(p, Query::Implementation),
            "textDocument/completion" => |s, p| s.editor(p, Query::Completion),
            "textDocument/signatureHelp" => |s, p| s.editor(p, Query::SignatureHelp),
            "textDocument/inlayHint" => |s, p| s.editor(p, Query::InlayHint),
            _ => return None,
        })
    }

    fn file(&self, p: &Value) -> Reply<&OpenFile> {
        self.open.get(uri(p)?).ok_or(INVALID)
    }

    fn live_file(&mut self, uri: &str) -> Reply<&OpenFile> {
        if !self.open.contains_key(uri) {
            return Err(INVALID);
        }
        self.prepare_live(uri)?;
        if self.cancelled() {
            return Err(CANCELLED);
        }
        Ok(&self.open[uri])
    }

    fn editor(&mut self, p: &Value, method: Query) -> Reply {
        let uri = uri(p)?;
        self.query(Editor::parse(method, uri, p)?)
    }

    fn cursor<'p>(&mut self, p: &'p Value) -> Reply<Cursor<'p>> {
        let uri = uri(p)?;
        let file = self.live_file(uri)?;
        let byte = file.doc.offset(&p["position"]).ok_or(INVALID)?;
        Ok(Cursor { uri, byte })
    }

    fn rename_at(&self, Cursor { uri, byte }: Cursor<'_>, new_name: Option<&str>) -> Reply {
        self.rename(uri, &self.open[uri].doc, byte, new_name)
            .map_err(|reason| (-32803, reason))
    }

    fn document_links(&self, uri: &str) -> Reply {
        let file = self.open.get(uri).ok_or(INVALID)?;
        let doc = file
            .view(self.target(uri))
            .map_or(&file.doc, |view| &view.doc);
        Ok(self.require_links(uri, doc))
    }

    fn on_type_formatting(&mut self, p: &Value) -> Reply {
        if p["ch"].as_str().ok_or(INVALID)? != "\n" {
            return Ok(Value::Null);
        }
        let doc = &self.file(p)?.doc;
        let byte = doc.offset(&p["position"]).ok_or(INVALID)?;
        Ok(protocol::auto_end(doc, byte, &p["options"])
            .map_or(Value::Null, |edit| Value::Array(vec![edit])))
    }

    fn invalidate_runs(&mut self, root: String) -> Reply {
        let changed = self.inputs.get_mut().unwrap().invalidate_runs(Some(&root));
        if changed {
            self.invalidate(ChangeSet::Input(Some(&root)));
        }
        Ok(Value::Bool(changed))
    }

    fn initialize(&mut self, params: &Value) -> Reply {
        self.invalidate(ChangeSet::Target(None));
        self.projects = Project::folders(params);
        self.completion_label_details = params["capabilities"]["textDocument"]["completion"]
            ["completionItem"]["labelDetailsSupport"]
            .as_bool()
            .unwrap_or(false);
        self.windows_files = params["microliteHost"]["platform"]
            .as_str()
            .map_or(cfg!(windows), |host| host == "win32");
        self.compact_unknowns = params["initializationOptions"]["compactUnknowns"]
            .as_bool()
            .unwrap_or(true);
        self.default_target = crate::target::Target::detect(params, vec![], None);
        Ok(json!({
            "capabilities":{"textDocumentSync":1,"definitionProvider":true,"typeDefinitionProvider":true,"implementationProvider":true,"referencesProvider":true,
                "documentOnTypeFormattingProvider":{"firstTriggerCharacter":"\n"},
                "documentHighlightProvider":true,"documentLinkProvider":{},
                "renameProvider":{"prepareProvider":true},"hoverProvider":true,
                "foldingRangeProvider":true,"selectionRangeProvider":true,
                "workspaceSymbolProvider":true,"documentSymbolProvider":true,"inlayHintProvider":true,
                "diagnosticProvider":{"interFileDependencies":true,"workspaceDiagnostics":false},
                "codeActionProvider":{"codeActionKinds":["quickfix"]},
                "signatureHelpProvider":{"triggerCharacters":["(",",",":"],"retriggerCharacters":[")"]},"completionProvider":{"triggerCharacters":[".",":","\"","/","@"]}},
            "serverInfo":{"name":"Microlite","version":env!("CARGO_PKG_VERSION")}
        }))
    }

    fn select_entrypoint(&mut self, root: String, name: &str) -> Reply {
        let project = self
            .projects
            .iter_mut()
            .find(|p| p.root == root)
            .ok_or(INVALID)?;
        project.select(name).ok_or((-32602, "Unknown entrypoint"))?;
        self.invalidate(ChangeSet::Target(Some(&root)));
        Ok(Value::Bool(true))
    }
}

#[cfg(test)]
mod tests;
