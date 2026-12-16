use crate::{analysis::Analysis, document::Document, index::Index, project::Project};
use percent_encoding::{AsciiSet, CONTROLS, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Parser;

struct OpenFile {
    doc: Document,
    index: Index,
}

pub struct Server {
    parser: Parser,
    projects: Vec<Project>,
    disk: BTreeMap<String, Index>,
    stdlib: BTreeSet<String>,
    open: BTreeMap<String, OpenFile>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            parser: crate::parser(),
            projects: vec![],
            disk: BTreeMap::new(),
            stdlib: BTreeSet::new(),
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
                self.projects = Project::folders(params);
                return Ok(json!({
                    "capabilities":{"textDocumentSync":1,"definitionProvider":true,"hoverProvider":true,
                        "documentSymbolProvider":true,"inlayHintProvider":true,
                        "signatureHelpProvider":{"triggerCharacters":["(",",",":"],"retriggerCharacters":[")"]},"completionProvider":{"triggerCharacters":[".",":"]}},
                    "serverInfo":{"name":"Uvite","version":env!("CARGO_PKG_VERSION")}
                }));
            }
            "initialized" | "shutdown" | "exit" => return Ok(Value::Null),
            "uvite/file" | "uvite/stdlib" => {
                let uri = params["uri"].as_str().ok_or(invalid)?;
                match params.get("text") {
                    Some(Value::String(text)) => {
                        let doc = Document::new(&mut self.parser, text.clone(), 0);
                        self.disk
                            .insert(uri.into(), Project::collect(&self.projects, uri, &doc));
                        if method == "uvite/stdlib" {
                            self.stdlib.insert(uri.into());
                        }
                    }
                    Some(Value::Null) => {
                        self.disk.remove(uri);
                        self.stdlib.remove(uri);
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
                        index: Project::collect(&self.projects, uri, &doc),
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
                    f.index = Project::collect(&self.projects, uri, &f.doc);
                }
            }
            "textDocument/didClose" => {
                self.open.remove(uri);
            }
            "textDocument/documentSymbol" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                return Ok(f.index.symbols());
            }
            "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/completion"
            | "textDocument/signatureHelp"
            | "textDocument/inlayHint" => {
                let f = self.open.get(uri).ok_or(invalid)?;
                let analysis = Analysis {
                    doc: &f.doc,
                    workspace: self,
                    uri,
                    files: self.reachable(uri),
                };
                if method == "textDocument/inlayHint" {
                    let start = f.doc.offset(&params["range"]["start"]).ok_or(invalid)?;
                    let end = f.doc.offset(&params["range"]["end"]).ok_or(invalid)?;
                    if start > end {
                        return Err(invalid);
                    }
                    return Ok(analysis.inlay_hints(start, end));
                }
                let byte = f.doc.offset(&params["position"]).ok_or(invalid)?;
                return Ok(match method {
                    "textDocument/signatureHelp" => analysis.signature_help(byte),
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

    pub(crate) fn imports(&self, uri: &str, path: &str) -> Vec<String> {
        if !path.starts_with('.') {
            return vec![];
        }
        // VS Code escapes "+" and "@" in file paths. Standard file URLs
        // can leave them literal. Return the spelling used by the host.
        const EDITOR: &AsciiSet = &NON_ALPHANUMERIC
            .remove(b'/')
            .remove(b'.')
            .remove(b'-')
            .remove(b'_')
            .remove(b'~')
            .remove(b'*');
        const FILE: &AsciiSet = &CONTROLS
            .add(b' ')
            .add(b'"')
            .add(b'<')
            .add(b'>')
            .add(b'`')
            .add(b'#')
            .add(b'?')
            .add(b'{')
            .add(b'}')
            .add(b'%')
            .add(b'\\');
        let Some(base) = relative(uri, path, EDITOR) else {
            return vec![];
        };
        let files = self.files_at(&base);
        if files.is_empty()
            && base.contains('%')
            && let Some(alt) = relative(uri, path, FILE)
            && alt != base
        {
            return self.files_at(&alt);
        }
        files
    }

    fn files_at(&self, base: &str) -> Vec<String> {
        if base.ends_with("/*") || base.ends_with("/**") {
            let prefix = base.trim_end_matches('*').to_string();
            let recursive = base.ends_with("/**");
            let mut paths = Vec::new();
            for key in self
                .disk
                .range(prefix.clone()..)
                .map(|(k, _)| k)
                .take_while(|k| k.starts_with(&prefix))
                .chain(self.open.keys().filter(|k| k.starts_with(&prefix)))
            {
                let suffix = &key[prefix.len()..];
                if suffix.ends_with(".cr") && (recursive || !suffix.contains('/')) {
                    paths.push(key.clone());
                }
            }
            // Crystal visits sorted files first, then subdirectories.
            paths.sort_unstable_by(|a, b| {
                let (adir, afile) = a.rsplit_once('/').unwrap();
                let (bdir, bfile) = b.rsplit_once('/').unwrap();
                adir.split('/').cmp(bdir.split('/')).then(afile.cmp(bfile))
            });
            paths.dedup();
            return paths;
        }
        let name = base.rsplit('/').next().unwrap();
        let file = if base.ends_with(".cr") {
            base.to_owned()
        } else {
            format!("{base}.cr")
        };
        let nested = format!("{base}/{}.cr", name.trim_end_matches(".cr"));
        [file, nested]
            .into_iter()
            .find(|candidate| self.index(candidate).is_some())
            .into_iter()
            .collect()
    }

    fn graph(&self, root: &str) -> Vec<(String, &Index)> {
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
            for path in index.requires.iter().rev() {
                pending.extend(self.imports(&uri, path).into_iter().rev());
            }
            files.push((uri, index));
        }
        files
    }

    fn reachable(&self, uri: &str) -> Vec<(String, &Index)> {
        // A leaf file such as a view can use siblings imported by its program.
        // Never merge a different target just because it shares the workspace.
        let mut files = Project::find(&self.projects, uri)
            .and_then(|project| {
                project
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
                    .map(|entry| self.graph(&entry))
                    .find(|files| files.iter().any(|(path, _)| path == uri))
            })
            .unwrap_or_else(|| self.graph(uri));
        for uri in &self.stdlib {
            if !files.iter().any(|(path, _)| path == uri)
                && let Some(index) = self.index(uri)
            {
                files.push((uri.clone(), index));
            }
        }
        files
    }
}

fn relative(uri: &str, path: &str, escapes: &'static AsciiSet) -> Option<String> {
    // Source paths are literal UTF-8, while the editor sends escaped URIs.
    // Preserve the existing directory, including escaped drives and authorities.
    let (scheme, rest) = uri.split_once(':')?;
    let (authority, file) = if let Some(rest) = rest.strip_prefix("//") {
        let (host, file) = rest.split_once('/')?;
        (format!("//{host}"), file)
    } else {
        (String::new(), rest.strip_prefix('/')?)
    };
    let encoded = utf8_percent_encode(path, escapes).to_string();
    let mut parts: Vec<_> = file.split('/').collect();
    parts.pop();
    for component in encoded.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(component),
        }
    }
    Some(format!("{scheme}:{authority}/{}", parts.join("/")))
}
