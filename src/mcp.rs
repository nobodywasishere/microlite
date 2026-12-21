//! Read-only MCP adapter. The client can ask typed questions about project
//! files, never supply JSON-RPC methods, change the root or execute a build.
use super::{config, disk_file, files, index, rpc_error, source, stdlib_files};
use microlite::Server;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, Read, Write},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};
use url::Url;

const VERSION: &str = "2025-11-25";

// Tool name, LSP request, whether it takes a cursor position, help.
const TOOLS: &[(&str, &str, bool, &str)] = &[
    (
        "definition",
        "definition",
        true,
        "Go to the declaration of a symbol.",
    ),
    (
        "hover",
        "hover",
        true,
        "Inspect the type, signature and documentation of a symbol.",
    ),
    (
        "completion",
        "completion",
        true,
        "Complete Crystal code at the cursor.",
    ),
    (
        "references",
        "references",
        true,
        "Find references to a symbol including its declaration.",
    ),
    (
        "signature_help",
        "signatureHelp",
        true,
        "Inspect call signatures and the active parameter.",
    ),
    (
        "symbols",
        "documentSymbol",
        false,
        "List declarations in a file.",
    ),
    (
        "inlay_hints",
        "inlayHint",
        false,
        "Show inferred types and argument names in a file.",
    ),
    (
        "diagnostics",
        "diagnostic",
        false,
        "Analyze a file for live diagnostics without compiling.",
    ),
];

fn tools() -> Value {
    let tools: Vec<_> = TOOLS.iter().map(|(name, _, cursor, description)| {
        let mut schema = json!({
            "type":"object", "additionalProperties":false, "required":["path"],
            "properties":{"path":{"type":"string","description":"Workspace-relative .cr or .ecr source path"}}
        });
        if *cursor {
            schema["required"] = json!(["path","line","column"]);
            schema["properties"]["line"] = json!({"type":"integer","minimum":1,"description":"1-based line"});
            schema["properties"]["column"] = json!({"type":"integer","minimum":1,"description":"1-based UTF-16 column"});
        }
        json!({"name":name,"description":description,"inputSchema":schema,
            "annotations":{"readOnlyHint":true,"openWorldHint":false}})
    }).collect();
    json!({"tools":tools})
}

#[derive(Default)]
struct Project {
    server: Server,
    incomplete_sdk: bool,
    stamps: HashMap<PathBuf, (SystemTime, u64)>,
}

fn uri(path: &Path) -> io::Result<String> {
    Url::from_file_path(path)
        .map(String::from)
        .map_err(|_| io::Error::other("Invalid file path"))
}

impl Project {
    fn load(root: &Path) -> io::Result<Self> {
        let mut project = Self::default();
        let settings = if root.join(".microlite.json").is_symlink() {
            Value::Null
        } else {
            config(root).unwrap_or_default()
        };
        let folder = json!({"uri":uri(root)?,"microlite":settings});
        project
            .server
            .request(json!({"method":"initialize", "params":{"workspaceFolders":[folder]}}));
        // Only the operator's environment may authorize a separate SDK
        // outside this root. Project configuration cannot expand the scope.
        let sdk = settings["stdlibPath"]
            .as_str()
            .and_then(|s| fs::canonicalize(s).ok())
            .filter(|p| p.starts_with(root));
        for entry in stdlib_files(json!(sdk), vec![root.to_owned()]) {
            if !entry.is_ok_and(|(sdk, file)| index(&mut project.server, &file, Some(&sdk))) {
                project.incomplete_sdk = true;
            }
        }
        Ok(project)
    }

    // Agent clients edit on disk and do not send LSP file-watch messages.
    // Keep the SDK warm and reindex only new or modified workspace files.
    fn refresh(&mut self, root: &Path) -> bool {
        let mut next = HashMap::new();
        let mut complete = !self.incomplete_sdk;
        for entry in files(vec![root.to_owned()]) {
            let Ok(path) = entry else {
                complete = false;
                continue;
            };
            let stamp = fs::symlink_metadata(&path)
                .ok()
                .filter(|m| m.is_file())
                .and_then(|m| Some((m.modified().ok()?, m.len())));
            let Some(stamp) = stamp else {
                complete = false;
                continue;
            };
            if self.stamps.remove(&path) == Some(stamp) || index(&mut self.server, &path, None) {
                next.insert(path, stamp);
            } else {
                complete = false;
            }
        }
        for removed in self.stamps.keys() {
            if let Ok(uri) = uri(removed) {
                disk_file(&mut self.server, &uri, removed, None, true);
            }
        }
        self.stamps = next;
        self.server.finish_indexing(complete);
        complete
    }

    fn query(&mut self, path: &Path, method: &str, position: Value) -> io::Result<Value> {
        let uri = uri(path)?;
        let text = fs::read_to_string(path)?;
        let mut params = json!({"textDocument":{"uri":uri}});
        match method {
            "inlayHint" => {
                let line = text.matches('\n').count();
                let character = text
                    .rsplit('\n')
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('\r')
                    .encode_utf16()
                    .count();
                params["range"] = json!({"start":{"line":0,"character":0},"end":{"line":line,"character":character}});
            }
            "references" => params["context"] = json!({"includeDeclaration":true}),
            _ => {}
        }
        if !position.is_null() {
            params["position"] = position;
        }
        self.server.request(json!({"method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri, "text":text, "version":1}}}));
        let reply = self
            .server
            .request(json!({"id":1,"method":format!("textDocument/{method}"), "params":params}));
        let mut reply = reply.ok_or_else(|| io::Error::other("Missing analysis result"))?;
        if method == "definition"
            && let Some(locations) = reply["result"].as_array_mut()
        {
            for i in 0..locations.len() {
                if let Some(origin) = self.server.macro_origin(&locations[i])
                    && !locations.contains(&origin)
                {
                    locations.push(origin);
                }
            }
        }
        self.server.request(
            json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
        );
        if let Some(error) = reply["error"]["message"].as_str() {
            return Err(io::Error::other(error.to_owned()));
        }
        Ok(reply["result"].take())
    }
}

fn resolve(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let mut path = root.to_owned();
    let invalid = || io::Error::other("Expected a regular .cr or .ecr file within this workspace");
    for component in Path::new(relative).components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) if name != ".git" && name != "node_modules" => path.push(name),
            _ => return Err(invalid()),
        }
        if path.is_symlink() {
            return Err(invalid());
        }
    }
    if !source(&path, false) || !path.is_file() || !path.canonicalize()?.starts_with(root) {
        return Err(invalid());
    }
    Ok(path)
}

#[derive(PartialEq)]
enum State {
    Starting,
    Handshake,
    Ready,
}

struct Session {
    root: PathBuf,
    state: State,
    project: Option<Project>,
}

impl Session {
    fn call(&mut self, params: &Value) -> Result<Value, (i32, &'static str)> {
        let (_, method, cursor, _) = TOOLS
            .iter()
            .find(|(name, ..)| params["name"] == *name)
            .ok_or((-32602, "Unknown tool"))?;
        let args = &params["arguments"];
        let invalid = (
            -32602,
            "Expected path and, for cursor tools, 1-based line and UTF-16 column",
        );
        let path = args["path"].as_str().ok_or(invalid)?;
        let coordinate = |key: &str| {
            args[key]
                .as_u64()
                .and_then(|v| v.checked_sub(1))
                .ok_or(invalid)
        };
        let position = if *cursor {
            json!({"line":coordinate("line")?,"character":coordinate("column")?})
        } else {
            Value::Null
        };
        if args.as_object().map(|a| a.len()) != Some(if *cursor { 3 } else { 1 }) {
            return Err(invalid);
        }
        let result = (|| -> io::Result<Value> {
            let path = resolve(&self.root, path)?;
            if self.project.is_none() {
                self.project = Some(Project::load(&self.root)?);
            }
            let project = self.project.as_mut().unwrap();
            let complete = project.refresh(&self.root);
            let answer = project.query(&path, method, position)?;
            let mut content = vec![json!({"type":"text","text":answer.to_string()})];
            if !complete {
                content.push(json!({"type":"text","text":"Partial workspace index. Some files were unreadable or exceeded the scan limit."}));
            }
            Ok(json!({"content":content}))
        })();
        Ok(result.unwrap_or_else(
            |e| json!({"isError":true,"content":[{"type":"text","text":e.to_string()}]}),
        ))
    }

    fn respond(&mut self, msg: Value) -> Option<Value> {
        let invalid = || rpc_error(&Value::Null, -32600, "Invalid request");
        let Some(method) = msg["method"].as_str() else {
            return Some(invalid());
        };
        if msg["jsonrpc"] != "2.0" {
            return Some(invalid());
        }
        let Some(id) = msg.get("id") else {
            if method == "notifications/initialized" && self.state == State::Handshake {
                self.state = State::Ready;
            }
            return None;
        };
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return Some(invalid());
        }
        let params = &msg["params"];
        let result = match method {
            "ping" => Ok(json!({})),
            "initialize" if self.state == State::Starting => {
                let Some(version) = params["protocolVersion"].as_str() else {
                    return Some(rpc_error(id, -32602, "Missing protocolVersion"));
                };
                self.state = State::Handshake;
                let version = match version {
                    "2024-11-05" | "2025-06-18" => version,
                    _ => VERSION,
                };
                Ok(
                    json!({"protocolVersion":version, "capabilities":{"tools":{}},
                    "serverInfo":{"name":"microlite","version":env!("CARGO_PKG_VERSION")},
                    "instructions":"Use workspace-relative Crystal and ECR paths. Inputs use 1-based lines and UTF-16 columns. Results are LSP JSON with 0-based UTF-16 positions."}),
                )
            }
            "initialize" => Err((-32600, "Already initialized")),
            _ if self.state != State::Ready => Err((-32002, "Server not initialized")),
            "tools/list" => Ok(tools()),
            "tools/call" => self.call(params),
            _ => Err((-32601, "Unknown method")),
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, message)) => rpc_error(id, code, message),
        })
    }
}

pub(super) fn serve(root: &Path) -> io::Result<()> {
    let root = root.canonicalize()?;
    if !root.is_dir() {
        return Err(io::Error::other("Expected a workspace directory"));
    }
    let mut session = Session {
        root,
        state: State::Starting,
        project: None,
    };
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    // MCP uses newline-delimited UTF-8 JSON, never LSP Content-Length framing.
    let mut bytes = Vec::new();
    const LIMIT: u64 = 1024 * 1024;
    loop {
        bytes.clear();
        let size = (&mut input).take(LIMIT).read_until(b'\n', &mut bytes)?;
        if size == 0 {
            return Ok(());
        }
        let reply = if size == LIMIT as usize && !bytes.ends_with(b"\n") {
            input.skip_until(b'\n')?;
            rpc_error(&Value::Null, -32600, "Request too large")
        } else {
            match serde_json::from_slice(&bytes) {
                Ok(msg) => match session.respond(msg) {
                    Some(reply) => reply,
                    None => continue,
                },
                Err(_) => rpc_error(&Value::Null, -32700, "Parse error"),
            }
        };
        serde_json::to_writer(&mut output, &reply)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
}
