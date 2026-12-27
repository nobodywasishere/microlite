//! Read-only MCP adapter. The client can ask typed questions about project
//! files, never supply JSON-RPC methods, change the root or execute a build.
mod calls;
mod inspect;
mod query;
mod watch;
use super::{config, disk_file, index, observed_files, rpc_error, source, stdlib_files};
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
        "type_impact",
        "impact",
        true,
        "Inspect direct consumers and compare their restrictions with an optional proposed result type.",
    ),
    (
        "call_hierarchy",
        "hierarchy",
        true,
        "Follow resolved outgoing calls or incoming callers. Depth defaults to one.",
    ),
    (
        "inspect_symbol",
        "inspect",
        true,
        "Return the signature, type, docs, definition, reference count and program membership.",
    ),
    (
        "workspace_status",
        "status",
        false,
        "Show root, indexing readiness and entrypoints. Pass a path to check membership.",
    ),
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

fn named(method: &str) -> bool {
    matches!(
        method,
        "impact" | "hierarchy" | "inspect" | "hover" | "definition" | "references"
    )
}

fn tools() -> Value {
    let mut tools: Vec<_> = TOOLS.iter().map(|(name, method, cursor, description)| {
        let mut schema = json!({
            "type":"object", "additionalProperties":false, "required":["path"],
            "properties":{"path":{"type":"string","description":"Workspace-relative .cr, .ecr or .jbuilder source path"}}
        });
        if *name=="workspace_status" {schema["required"]=json!([]);}
        if *cursor {
            schema["required"] = json!(["path","line","column"]);
            schema["properties"]["line"] = json!({"type":"integer","minimum":1,"description":"1-based line"});
            schema["properties"]["column"] = json!({"type":"integer","minimum":1,"description":"1-based UTF-16 column"});
        }
        if named(method) {
            schema["required"]=json!([]);
            schema["oneOf"]=json!([{"required":["path","line","column"],"not":{"required":["symbol"]}},{"required":["symbol"],"not":{"anyOf":[{"required":["line"]},{"required":["column"]}]}}]);
            schema["properties"]["symbol"]=json!({"type":"string","minLength":1,"description":"Crystal name e.g. A::B#read or A::B.build. Optionally restrict to path."});
        }
        if *method=="impact" {
            schema["properties"]["proposed_type"]=json!({"type":"string","minLength":1,"maxLength":512});
        }
        if *method=="hierarchy" {
            schema["properties"]["depth"]=json!({"type":"integer","minimum":1,"maximum":3});
            schema["properties"]["direction"]=json!({"enum":["incoming","outgoing"]});
        }
        if *method=="references" {
            schema["properties"]["compact"]=json!({"type":"boolean","description":"Group uses by file with one-based positions and separate definitions"});
            schema["properties"]["snippets"]=json!({"type":"boolean","description":"Include source lines in compact results"});
        }
        json!({"name":name,"description":description,"inputSchema":schema,
            "annotations":{"readOnlyHint":true,"openWorldHint":false}})
    }).collect();
    tools.push(json!({"name":"batch","description":"Run up to 32 independent queries on one snapshot. Each item has operation, optional id and the tool arguments.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["requests"],"properties":{"requests":{"type":"array","minItems":1,"maxItems":32,"items":{"type":"object","required":["operation"],"properties":{"operation":{"enum":TOOLS.iter().map(|t|t.0).collect::<Vec<_>>()}}}}}},
        "annotations":{"readOnlyHint":true,"openWorldHint":false}}));
    json!({"tools":tools})
}

#[derive(PartialEq)]
struct Stamp {
    modified: SystemTime,
    len: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

fn stamp(path: &Path) -> Option<Stamp> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(path).ok().filter(|m| m.is_file())?;
    Some(Stamp {
        modified: m.modified().ok()?,
        len: m.len(),
        #[cfg(unix)]
        identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
    })
}

#[derive(Default)]
struct Project {
    server: Server,
    incomplete_sdk: bool,
    opened: Vec<String>,
    stamps: HashMap<PathBuf, Stamp>,
    watch: watch::Watch,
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
            .request(json!({"method":"initialize", "params":{
                "capabilities":{"textDocument":{"documentSymbol":{"hierarchicalDocumentSymbolSupport":true}}},
                "workspaceFolders":[folder]
            }}));
        // Only the operator's environment may authorize a separate SDK
        // outside this root. Project configuration cannot expand the scope.
        let sdk = settings["stdlibPath"]
            .as_str()
            .and_then(|s| fs::canonicalize(s).ok())
            .filter(|p| p.starts_with(root));
        super::cache::read_snapshots(&mut project.server, root);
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
        let start = std::env::var_os("MICROLITE_PROFILE").map(|_| std::time::Instant::now());
        let changes = self.watch.changes();
        let complete = if changes
            .as_ref()
            .is_some_and(|paths| paths.iter().all(|path| self.refresh_path(path)))
        {
            !self.incomplete_sdk
        } else {
            self.scan(root)
        };
        if let Some(start) = start {
            eprintln!(
                "PROFILE mcp/refresh total={:.3} files={} events={:?}",
                start.elapsed().as_secs_f64() * 1000.,
                self.stamps.len(),
                changes.as_ref().map(|p| p.len())
            );
        }
        complete
    }

    fn refresh_path(&mut self, path: &Path) -> bool {
        let Some(current) = stamp(path) else {
            return false;
        };
        // A write event is evidence even if the timestamp is unchanged.
        if !index(&mut self.server, path, None) {
            return false;
        }
        self.stamps.insert(path.to_owned(), current);
        true
    }

    fn scan(&mut self, root: &Path) -> bool {
        self.watch = watch::Watch::default();
        let mut watch = watch::Watch::start();
        let mut next = HashMap::new();
        let mut complete = true;
        for entry in observed_files(vec![root.to_owned()], |path, file| {
            watch.observe(path, file)
        }) {
            let Ok(path) = entry else {
                complete = false;
                continue;
            };
            let Some(stamp) = stamp(&path) else {
                complete = false;
                continue;
            };
            if self.stamps.remove(&path).as_ref() == Some(&stamp)
                || index(&mut self.server, &path, None)
            {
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
        if complete {
            self.watch = watch;
        }
        complete &= !self.incomplete_sdk;
        self.server.discard_index_caches();
        self.server.finish_indexing(complete);
        complete
    }

    fn close(&mut self) {
        for uri in self.opened.drain(..) {
            self.server.close_document(&uri);
        }
    }

    fn open(&mut self, path: &Path) -> io::Result<String> {
        let uri = uri(path)?;
        if !self.opened.contains(&uri) {
            self.server.open_indexed(&uri).map_err(io::Error::other)?;
            self.opened.push(uri.clone());
        }
        Ok(uri)
    }

    fn query(&mut self, path: &Path, method: &str, position: Value) -> io::Result<Value> {
        let uri = self.open(path)?;
        let text = self.server.source(&uri).unwrap();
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
            "hover" => {
                return self
                    .server
                    .hover_at(&uri, serde_json::from_value(position)?)
                    .map_err(io::Error::other);
            }
            "references" => {
                return self
                    .server
                    .reference_locations(&uri, serde_json::from_value(position)?, true)
                    .map(|items| json!(items))
                    .map_err(io::Error::other);
            }
            _ => {}
        }
        if !position.is_null() {
            params["position"] = position;
        }
        let reply = self
            .server
            .request(json!({"id":1,"method":format!("textDocument/{method}"), "params":params}));
        let mut reply = reply.ok_or_else(|| io::Error::other("Missing analysis result"))?;
        if let Some(error) = reply["error"]["message"].as_str() {
            return Err(io::Error::other(error.to_owned()));
        }
        Ok(reply["result"].take())
    }
}

fn resolve(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let mut path = root.to_owned();
    let invalid =
        || io::Error::other("Expected a regular .cr, .ecr or .jbuilder file within this workspace");
    for component in Path::new(relative).components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) if !super::excluded_directory(name) => path.push(name),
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
                    "instructions":"Use workspace-relative Crystal and ECR paths. Inputs use 1-based lines and UTF-16 columns. Raw LSP results use 0-based UTF-16 positions. Inspection and compact results use 1-based positions."}),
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
