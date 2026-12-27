//! The dispatch table owns the wire names. Document sync and queries share
//! decoding rules, but only the handlers that need the program prepare it.
use super::params::{self, Cursor, root, uri};
use super::*;

pub(super) type Reply<T = Value> = Result<T, (i32, &'static str)>;
pub(super) const INVALID: (i32, &str) = (-32602, "Invalid parameters");

pub(super) const CANCELLED: (i32, &str) = (-32800, "Request cancelled");

pub(super) fn error_code(error: AnalysisError) -> (i32, &'static str) {
    match error {
        AnalysisError::Cancelled => CANCELLED,
        AnalysisError::MissingDocument | AnalysisError::InvalidPosition => INVALID,
    }
}

type Handler = fn(&mut Server, &Value) -> Reply;

impl Server {
    fn sync_document(&mut self, change: DocumentChange<'_>) -> Reply {
        self.apply_change(change).map_err(|_| INVALID)?;
        Ok(Value::Null)
    }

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
            "textDocument/onTypeFormatting" => Self::on_type_formatting,
            "textDocument/didOpen" => |s, p| s.sync_document(params::open(p)?),
            "textDocument/didChange" => |s, p| s.sync_document(params::change(p)?),
            "textDocument/didClose" => |s, p| s.sync_document(DocumentChange::Close(uri(p)?)),
            "textDocument/diagnostic" => |s, p| {
                Ok(protocol::report(
                    &s.host
                        .diagnostics(uri(p)?, p["syntaxOnly"] == true)
                        .map_err(error_code)?,
                ))
            },
            "textDocument/codeAction" => {
                |s, p| s.code_action(params::range(p)?, params::quickfixes(p)?)
            }
            "textDocument/documentSymbol" => Self::document_symbols,
            "textDocument/foldingRange" => |s, p| Ok(protocol::folding(&s.file(p)?.doc)),
            "textDocument/selectionRange" => {
                |s, p| protocol::selection(&s.file(p)?.doc, &p["positions"]).ok_or(INVALID)
            }
            "textDocument/prepareRename" | "textDocument/rename" if !self.ready() => {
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
            "workspace/symbol" => |s, p| s.workspace_symbols(p["query"].as_str().ok_or(INVALID)?),
            "textDocument/documentLink" => |s, p| s.document_links(uri(p)?),
            "textDocument/documentHighlight" => |s, p| {
                let Cursor { uri, byte } = s.cursor(p)?;
                Ok(protocol::highlights(s.highlights(uri, byte)))
            },
            "textDocument/references" => |s, p| {
                let Cursor { uri, byte } = s.cursor(p)?;
                let include = p["context"]["includeDeclaration"]
                    .as_bool()
                    .ok_or(INVALID)?;
                Ok(s.with_references(uri, byte, include, protocol::locations))
            },
            "textDocument/hover" => |s, p| s.editor(p, Query::Hover),
            "textDocument/definition" => |s, p| s.definition(p),
            "textDocument/typeDefinition" => |s, p| s.editor(p, Query::TypeDefinition),
            "textDocument/implementation" => |s, p| s.editor(p, Query::Implementation),
            "textDocument/completion" => |s, p| s.editor(p, Query::Completion),
            "textDocument/signatureHelp" => |s, p| s.editor(p, Query::SignatureHelp),
            "textDocument/inlayHint" => |s, p| s.editor(p, Query::InlayHint),
            _ => return None,
        })
    }

    fn file(&self, p: &Value) -> Reply<&OpenFile> {
        self.open_file(uri(p)?).ok_or(INVALID)
    }

    fn document_symbols(&mut self, p: &Value) -> Reply {
        let index = &self.file(p)?.index;
        Ok(if self.client.nested_symbols {
            index.symbols()
        } else {
            super::symbols::flat(uri(p)?, &index.declarations)
        })
    }

    fn editor(&mut self, p: &Value, method: Query) -> Reply {
        let uri = uri(p)?;
        let result = self
            .editor_answer(params::editor(method, uri, p)?)
            .map_err(error_code)?;
        Ok(self.render(result))
    }

    fn definition(&mut self, p: &Value) -> Reply {
        let uri = uri(p)?;
        let request = params::editor(Query::Definition, uri, p)?;
        let cursor = request.range.span.start;
        let mut answer = self.editor_answer(request).map_err(error_code)?;
        if let Answer::Locations(items) = &mut answer {
            self.host.name_locations(uri, cursor, items);
        }
        Ok(self.render(answer))
    }

    fn cursor<'p>(&mut self, p: &'p Value) -> Reply<Cursor<'p>> {
        let uri = uri(p)?;
        let file = self.live_file(uri).map_err(error_code)?;
        let byte = file.doc.offset(&p["position"]).ok_or(INVALID)?;
        Ok(Cursor { uri, byte })
    }

    fn rename_at(&self, Cursor { uri, byte }: Cursor<'_>, new_name: Option<&str>) -> Reply {
        let rename = self
            .rename(uri, byte, new_name)
            .map_err(|reason| (-32803, reason))?;
        Ok(protocol::rename(rename))
    }

    fn document_links(&self, uri: &str) -> Reply {
        let file = self.open_file(uri).ok_or(INVALID)?;
        let doc = file
            .view(self.target(uri))
            .map_or(&file.doc, |view| &view.doc);
        Ok(Value::Array(
            self.require_links(uri, doc)
                .into_iter()
                .map(|(range, target)| json!({"range":range,"target":target}))
                .collect(),
        ))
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

    fn initialize(&mut self, params: &Value) -> Reply {
        self.client.completion_label_details = params["capabilities"]["textDocument"]["completion"]
            ["completionItem"]["labelDetailsSupport"]
            .as_bool()
            .unwrap_or(false);
        self.client.nested_symbols = params["capabilities"]["textDocument"]["documentSymbol"]["hierarchicalDocumentSymbolSupport"]
            == true;
        let windows_files = params["microliteHost"]["platform"]
            .as_str()
            .map_or(cfg!(windows), |host| host == "win32");
        self.client.compact_unknowns = params["initializationOptions"]["compactUnknowns"]
            .as_bool()
            .unwrap_or(true);
        self.host.configure(
            Project::folders(params),
            crate::target::Target::detect(params, vec![], None),
            windows_files,
        );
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
        self.host
            .select_program(&root, name)
            .map_err(|err| match err {
                SelectionError::UnknownRoot => INVALID,
                SelectionError::UnknownEntry => (-32602, "Unknown entrypoint"),
            })?;
        Ok(Value::Bool(true))
    }
}

impl Server {
    /// Resolve navigation in the same program and alternates as LSP, without
    /// passing symbol identity through the wire format.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn definitions(
        &mut self,
        uri: &str,
        start: crate::document::Position,
    ) -> Result<Vec<Location>, &'static str> {
        match profile::message("textDocument/definition", || {
            self.at_position(uri, start, Query::Definition)
        })? {
            Answer::Locations(items) => Ok(items),
            _ => unreachable!("definition always returns locations"),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn hover_at(
        &mut self,
        uri: &str,
        start: crate::document::Position,
    ) -> Result<Value, &'static str> {
        profile::message("textDocument/hover", || {
            self.at_position(uri, start, Query::Hover)
        })
        .map(|answer| self.render(answer))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn at_position(
        &mut self,
        uri: &str,
        start: crate::document::Position,
        method: Query,
    ) -> Result<Answer, &'static str> {
        self.editor_answer(Editor::at(uri, start, method))
            .map_err(|e| error_code(e).1)
    }

    fn editor_answer(&mut self, mut request: Editor<'_>) -> Result<Answer, AnalysisError> {
        request
            .compact_unknowns
            .get_or_insert(self.client.compact_unknowns);
        self.host.query(request)
    }
    fn render(&self, answer: Answer) -> Value {
        match answer {
            Answer::Locations(items) => protocol::locations(&items),
            Answer::Hover(item) => protocol::hover(item),
            Answer::SignatureHelp(help) => protocol::signature_help(help),
            Answer::Hints(hints) => protocol::inlay_hints(hints),
            Answer::Completion(items, incomplete) => self.completion_list(
                protocol::completion(items, self.client.completion_label_details),
                incomplete,
            ),
            Answer::Imports(items) => {
                let items=items.into_iter().map(|(label,edit)| {
json!({"label":label,"kind":17,"textEdit":{"newText":edit.text,"range":edit.span}})
}).collect();
                self.completion_list(Value::Array(items), false)
            }
        }
    }
    // Additional files can add candidates even for a known receiver.
    fn completion_list(&self, items: Value, incomplete: bool) -> Value {
        if incomplete || !self.ready() {
            json!({"isIncomplete": true, "items": items})
        } else {
            items
        }
    }
}
impl Server {
    pub(super) fn code_action(&self, range: Range<'_>, quickfixes: bool) -> Reply {
        let uri = range.uri;
        let f = self.open_file(uri).ok_or(INVALID)?;
        let (start, end) = range.offsets(&f.doc).map_err(error_code)?;
        if !quickfixes {
            return Ok(json!([]));
        }
        let fixes = crate::diagnostics::actions(&f.doc, start, end);
        Ok(protocol::actions(uri, f.doc.version, fixes))
    }
}

#[cfg(test)]
mod tests;
