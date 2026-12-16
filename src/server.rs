use crate::{analysis::Analysis, document::Document, index::Index};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Parser;

struct OpenFile {
    doc: Document,
    index: Index,
}

pub struct Server {
    parser: Parser,
    disk: BTreeMap<String, Index>,
    open: BTreeMap<String, OpenFile>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            parser: crate::parser(),
            disk: BTreeMap::new(),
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

    fn dispatch(&mut self, method: &str, params: &Value) -> Result<Value, (i32, &'static str)> {
        let invalid = (-32602, "Invalid parameters");
        match method {
            "initialize" => {
                return Ok(json!({
                    "capabilities":{"textDocumentSync":1,"definitionProvider":true,"hoverProvider":true,
                        "documentSymbolProvider":true,"completionProvider":{"triggerCharacters":[".",":"]}},
                    "serverInfo":{"name":"Uvite","version":env!("CARGO_PKG_VERSION")}
                }));
            }
            "initialized" | "shutdown" | "exit" => return Ok(Value::Null),
            "uvite/file" => {
                let uri = params["uri"].as_str().ok_or(invalid)?;
                match params.get("text") {
                    Some(Value::String(text)) => {
                        let doc = Document::new(&mut self.parser, text.clone(), 0);
                        self.disk.insert(uri.into(), Index::collect(&doc));
                    }
                    Some(Value::Null) => {
                        self.disk.remove(uri);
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
        let version = || file["version"].as_i64().ok_or(invalid);
        match method {
            "textDocument/didOpen" => {
                let doc = Document::new(
                    &mut self.parser,
                    file["text"].as_str().ok_or(invalid)?.to_owned(),
                    version()?,
                );
                self.open.insert(
                    uri.to_owned(),
                    OpenFile {
                        index: Index::collect(&doc),
                        doc,
                    },
                );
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
                    f.index = Index::collect(&f.doc);
                }
            }
            "textDocument/didClose" => {
                self.open.remove(uri);
            }
            "textDocument/documentSymbol" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                return Ok(Value::Array(
                    f.index
                        .declarations
                        .iter()
                        .map(|decl| decl.symbol())
                        .collect(),
                ));
            }
            "textDocument/hover" | "textDocument/definition" | "textDocument/completion" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                let byte = f.doc.offset(&params["position"]).ok_or(invalid)?;
                let analysis = Analysis {
                    doc: &f.doc,
                    uri,
                    files: self.reachable(uri),
                };
                return Ok(match method {
                    "textDocument/hover" => analysis.hover(byte),
                    "textDocument/definition" => analysis.definition(byte),
                    _ => analysis.completion(byte),
                });
            }
            _ => return Err((-32601, "Unknown method")),
        }
        Ok(Value::Null)
    }

    fn index(&self, uri: &str) -> Option<&Index> {
        self.open
            .get(uri)
            .map(|f| &f.index)
            .or_else(|| self.disk.get(uri))
    }

    // Keep app and spec roots separate. Walk only the current file's literal require graph.
    fn reachable(&self, root: &str) -> Vec<(String, &Index)> {
        let mut files = Vec::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![root.to_owned()];
        while let Some(uri) = pending.pop() {
            if !seen.insert(uri.clone()) {
                continue;
            }
            let Some(index) = self.index(&uri) else {
                continue;
            };
            for path in &index.requires {
                if let Some(child) = relative(&uri, path) {
                    pending.push(child);
                }
            }
            files.push((uri, index));
        }
        files
    }
}

pub(crate) fn relative(uri: &str, path: &str) -> Option<String> {
    if !path.starts_with('.') {
        return None;
    }
    let (scheme, rest) = uri.split_once("://")?;
    let (authority, file) = rest.split_once('/')?;
    let mut parts: Vec<_> = file.split('/').collect();
    parts.pop();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(component),
        }
    }
    let ext = if path.ends_with(".cr") { "" } else { ".cr" };
    Some(format!("{scheme}://{authority}/{}{ext}", parts.join("/")))
}
