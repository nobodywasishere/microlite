//! Native hosts for the same JSON-RPC engine used by the editor worker.
use microlite::Server;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};
use url::Url;

mod mcp;
mod native_generators;
mod native_inputs;
mod native_macros;

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => serve(false),
        [flag] if flag == "--stdio" => serve(false),
        [flag] if flag == "--macros" => serve(true),
        [a, b] if (a == "--stdio" && b == "--macros") || (a == "--macros" && b == "--stdio") => {
            serve(true)
        }
        [flag] if flag == "--mcp" => mcp::serve(Path::new(".")),
        [flag, root] if flag == "--mcp" => mcp::serve(Path::new(root)),
        [cmd, location] if cmd == "inspect" => inspect(location),
        [flag] if flag == "--help" || flag == "-h" => {
            println!(
                "microlite [--stdio] [--macros]\n  --macros enables compiler reflection and on-demand generators. Use only with trusted workspaces.\nmicrolite --mcp [ROOT]\nmicrolite inspect PATH:LINE:COLUMN (1-based UTF-16)"
            );
            Ok(())
        }
        _ => Err(io::Error::other(
            "usage: microlite [--stdio] [--macros] | --mcp [ROOT] | inspect PATH:LINE:COLUMN",
        )),
    }
}

fn read_frame(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    const MAX_HEADERS: u64 = 8192;
    let mut headers = (&mut *input).take(MAX_HEADERS);
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if headers.read_line(&mut line)? == 0 {
            if headers.limit() == MAX_HEADERS {
                return Ok(None);
            }
            return Err(io::Error::other("truncated or excessive LSP headers"));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            if length.is_some() {
                return Err(io::Error::other("duplicate Content-Length"));
            }
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| io::Error::other("invalid Content-Length"))?,
            );
        }
    }
    let length = length
        .filter(|n| *n <= 64 * 1024 * 1024)
        .ok_or_else(|| io::Error::other("missing, invalid or excessive Content-Length"))?;
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

fn rpc_error(id: &Value, code: i32, reason: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code, "message":reason}})
}

fn file_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    url.to_file_path().ok()
}

// Native disk indexing emits file:///C:/... while clients can send
// file:///c%3A/... for the same document. Keep one key for open and disk
// overlays. Only normalize the drive, never the path or a UNC authority.
#[cfg(any(windows, test))]
fn normalize_drives(params: &mut Value) {
    let normalize = |value: Option<&mut Value>| {
        let Some(Value::String(uri)) = value else {
            return;
        };
        let Some(path) = uri.strip_prefix("file:///") else {
            return;
        };
        let (drive, rest) = path.split_once('/').unwrap_or((path, ""));
        if let [letter, b':'] | [letter, b'%', b'3', b'A' | b'a'] = drive.as_bytes()
            && letter.is_ascii_alphabetic()
        {
            *uri = format!(
                "file:///{}:/{rest}",
                char::from(letter.to_ascii_uppercase())
            );
        }
    };
    normalize(params.get_mut("rootUri"));
    normalize(params.pointer_mut("/textDocument/uri"));
    for field in ["workspaceFolders", "changes"] {
        if let Some(items) = params.get_mut(field).and_then(Value::as_array_mut) {
            for item in items {
                normalize(item.get_mut("uri"));
            }
        }
    }
}

fn config(root: &Path) -> Option<Value> {
    let path = root.join(".microlite.json");
    if !path.is_file() {
        return None;
    }
    let mut settings = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"entrypoints":[]}));
    if settings.get("stdlibPath").is_some_and(|v| {
        v.as_str()
            .is_none_or(|s| s.trim().is_empty() || s.contains('\0'))
    }) {
        return Some(json!({"entrypoints":[]}));
    }
    if let Some(path) = settings["stdlibPath"].as_str().filter(|p| !p.is_empty()) {
        settings["stdlibPath"] = json!(root.join(path).to_str());
    }
    Some(settings)
}

// The engine receives per-folder project settings. The native process shares
// one standard library, with explicit initialization options taking priority.
fn workspace(params: &mut Value) -> (Vec<PathBuf>, Value) {
    if params["workspaceFolders"]
        .as_array()
        .is_none_or(Vec::is_empty)
        && let Some(uri) = params["rootUri"].as_str()
    {
        params["workspaceFolders"] = json!([{"uri":uri}]);
    }
    let mut roots = Vec::new();
    let mut stdlib = params["initializationOptions"]["stdlibPath"].clone();
    if let Some(folders) = params
        .get_mut("workspaceFolders")
        .and_then(Value::as_array_mut)
    {
        for folder in folders {
            let Some(root) = folder["uri"].as_str().and_then(file_path) else {
                continue;
            };
            if let Some(options) = config(&root) {
                if stdlib.is_null() {
                    stdlib = options["stdlibPath"].clone();
                }
                folder["microlite"] = options;
            }
            roots.push(root);
        }
    }
    (roots, stdlib)
}

// Avoid PATH entries relative to the current directory and executables
// inside a project, even through symlinks.
fn compiler_command(workspaces: &[PathBuf]) -> Option<std::process::Command> {
    let roots: Vec<_> = workspaces
        .iter()
        .map(|root| root.canonicalize().unwrap_or_else(|_| root.clone()))
        .collect();
    let external = |path: &Path| !roots.iter().any(|root| path.starts_with(root));
    let dirs: Vec<_> = env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute() && external(dir))
        .filter_map(|dir| dir.canonicalize().ok())
        .filter(|dir| external(dir))
        .collect();
    let compiler = dirs
        .iter()
        .map(|dir| dir.join(format!("crystal{}", env::consts::EXE_SUFFIX)))
        .find(|path| path.is_file() && path.canonicalize().is_ok_and(|real| external(&real)))?;
    let mut command = std::process::Command::new(&compiler);
    command
        .current_dir(compiler.parent()?)
        .env("PATH", env::join_paths(&dirs).ok()?);
    Some(command)
}

fn compiler_stdlib(workspaces: &[PathBuf]) -> Option<PathBuf> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = compiler_command(workspaces)?
        .args(["env", "CRYSTAL_PATH"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let paths = std::str::from_utf8(&output.stdout).ok()?.trim();
    env::split_paths(paths)
        .find(|p| p.is_absolute() && p.join("string.cr").is_file())?
        .canonicalize()
        .ok()
}

fn stdlib_root(setting: &Value, workspaces: &[PathBuf]) -> Option<PathBuf> {
    if setting == false {
        return None;
    }
    if let Some(root) = setting
        .as_str()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("MICROLITE_STDLIB_PATH")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        })
    {
        return root.is_absolute().then_some(root);
    }

    // CRYSTAL_PATH usually includes ./lib. Never treat a relative project
    // directory as the installed standard library.
    if let Some(path) = env::var_os("CRYSTAL_PATH")
        && let Some(root) =
            env::split_paths(&path).find(|p| p.is_absolute() && p.join("string.cr").is_file())
    {
        return Some(root);
    }
    if let Some(root) = compiler_stdlib(workspaces) {
        return Some(root);
    }
    let mut roots = Vec::new();
    if let Some(prefix) = env::var_os("HOMEBREW_PREFIX").map(PathBuf::from) {
        roots.push(prefix.join("share/crystal/src"));
        roots.push(prefix.join("opt/crystal/share/crystal/src"));
    }
    roots.extend(
        [
            "/opt/homebrew/share/crystal/src",
            "/opt/homebrew/opt/crystal/share/crystal/src",
            "/usr/local/share/crystal/src",
            "/usr/local/opt/crystal/share/crystal/src",
            "/usr/share/crystal/src",
            "/usr/lib/crystal/lib",
            "/usr/lib/crystal/src",
            "/usr/lib/crystal",
            "/opt/crystal/share/crystal/src",
            "/opt/crystal/src",
            r"C:\Program Files\Crystal\src",
        ]
        .map(PathBuf::from),
    );
    roots
        .into_iter()
        .find(|p| p.is_absolute() && p.join("string.cr").is_file())
}

fn stdlib_files(
    setting: Value,
    workspaces: Vec<PathBuf>,
) -> impl Iterator<Item = io::Result<(Url, PathBuf)>> {
    // Defer discovery until after initialize. Yield the prelude and common
    // types first, then walk the rest of this SDK lazily without a file cap.
    std::iter::once_with(move || {
        let root = stdlib_root(&setting, &workspaces)?;
        let uri = Url::from_file_path(&root).ok()?;
        root.is_dir().then_some((root, uri))
    })
    .flatten()
    .flat_map(|(root, uri)| {
        let priority: Vec<_> = include_str!("../stdlib.txt")
            .lines()
            .map(|name| root.join(name))
            .collect();
        let rest = walk(vec![root.clone()], true);
        priority
            .clone()
            .into_iter()
            .filter(move |path| {
                path.is_file()
                    && !path
                        .ancestors()
                        .take_while(|p| *p != root)
                        .any(Path::is_symlink)
            })
            .map(Ok)
            .chain(rest.filter(move |path| !path.as_ref().is_ok_and(|p| priority.contains(p))))
            .map(move |path| path.map(|p| (uri.clone(), p)))
    })
}

fn disk_file(
    server: &mut Server,
    uri: &str,
    path: &Path,
    sdk: Option<&Url>,
    deleted: bool,
) -> bool {
    // Missing, non-regular and unreadable files must not retain stale declarations.
    let text = if !deleted && path.is_file() {
        fs::read_to_string(path).ok()
    } else {
        None
    };
    let loaded = deleted || text.is_some();
    let message = match sdk {
        Some(root) => {
            json!({"method":"microlite/stdlib", "params":{"rootUri":root.as_str(), "uri":uri, "text":text}})
        }
        None => json!({"method":"microlite/file", "params":{"uri":uri, "text":text}}),
    };
    server.request(message);
    loaded
}

fn source(path: &Path, sdk: bool) -> bool {
    path.extension()
        .is_some_and(|ext| ext == "cr" || (!sdk && ext == "ecr"))
}

// Surface workspace read failures so an incomplete scan cannot enable rename.
// Preserve the lazy walk and skip symlinks without treating them as errors.
fn walk(roots: Vec<PathBuf>, sdk: bool) -> impl Iterator<Item = io::Result<PathBuf>> {
    let mut pending: Vec<_> = roots.into_iter().map(Ok).collect();
    std::iter::from_fn(move || {
        while let Some(next) = pending.pop() {
            let path = match next {
                Ok(path) => path,
                Err(err) => return Some(Err(err)),
            };
            if path.is_file() {
                return Some(Ok(path));
            }
            let entries = match fs::read_dir(path) {
                Ok(entries) => entries,
                Err(err) => return Some(Err(err)),
            };
            for entry in entries {
                let (kind, entry) = match entry.and_then(|e| Ok((e.file_type()?, e))) {
                    Ok(pair) => pair,
                    Err(err) => {
                        pending.push(Err(err));
                        continue;
                    }
                };
                if kind.is_dir() {
                    if sdk || !matches!(entry.file_name().to_str(), Some(".git" | "node_modules")) {
                        pending.push(Ok(entry.path()));
                    }
                } else if kind.is_file() {
                    let path = entry.path();
                    if source(&path, sdk) {
                        pending.push(Ok(path));
                    }
                }
            }
        }
        None
    })
}

fn files(roots: Vec<PathBuf>) -> impl Iterator<Item = io::Result<PathBuf>> {
    const LIMIT: usize = 10_000;
    walk(roots, false)
        .take(LIMIT + 1)
        .enumerate()
        .map(|(i, path)| {
            if i == LIMIT {
                Err(io::Error::other("workspace file limit exceeded"))
            } else {
                path
            }
        })
}

fn index(server: &mut Server, path: &Path, sdk: Option<&Url>) -> bool {
    Url::from_file_path(path).is_ok_and(|uri| disk_file(server, uri.as_str(), path, sdk, false))
}

fn indexing_state(server: &mut Server, active: bool) {
    server.request(json!({"method":"microlite/indexing", "params":{"active":active}}));
}

fn update(
    server: &mut Server,
    message: &Value,
    diagnostics: &mut Diagnostics,
    inputs: &native_inputs::Inputs,
) -> bool {
    let params = &message["params"];
    let mut complete = true;
    let mut refresh = |uri: &Value, deleted| {
        if let Some(uri) = uri.as_str()
            && let Some(path) = file_path(uri)
            && source(&path, false)
        {
            let deleted = deleted || matches!(path.try_exists(), Ok(false));
            let target = inputs.index_target(&path);
            complete &= disk_file(
                server,
                uri,
                target.as_deref().unwrap_or(&path),
                None,
                deleted || target.is_none(),
            );
            if params.get("changes").is_some() {
                diagnostics.invalidate(server, Some(uri));
            }
        }
    };
    match message["method"].as_str() {
        Some("workspace/didChangeWatchedFiles") => {
            for change in params["changes"].as_array().into_iter().flatten() {
                match change["type"].as_u64() {
                    Some(1 | 2) => refresh(&change["uri"], false),
                    Some(3) => refresh(&change["uri"], true),
                    _ => {}
                }
            }
        }
        Some("textDocument/didClose" | "textDocument/didSave") => {
            refresh(&params["textDocument"]["uri"], false);
        }
        _ => {}
    }
    complete
}

// The native host scans lazily, so the final file count is unknown until
// both iterators finish. Never pause the scan for the client's token reply.
const INDEX_TOKEN: &str = "microlite/indexing";

enum Progress {
    Off,
    Ready,
    Requested,
    Active(usize),
}

impl Progress {
    fn update(&mut self, output: &mut impl Write, indexed: usize, more: bool) -> io::Result<()> {
        let Self::Active(last) = self else {
            return Ok(());
        };
        if !more {
            *self = Self::Off;
            progress(output, "end", indexed)
        } else if indexed - *last >= 64 {
            *last = indexed;
            progress(output, "report", indexed)
        } else {
            Ok(())
        }
    }
}

fn progress(output: &mut impl Write, kind: &str, files: usize) -> io::Result<()> {
    let unit = if files == 1 { "file" } else { "files" };
    let mut value = json!({"kind":kind,"message":format!("{files} {unit}")});
    if kind == "begin" {
        value["title"] = json!("Microlite · Indexing…");
        value["cancellable"] = json!(false);
    }
    work_done(output, &json!(INDEX_TOKEN), value)
}

fn work_done(output: &mut impl Write, token: &Value, value: Value) -> io::Result<()> {
    write_message(
        output,
        &json!({"jsonrpc":"2.0","method":"$/progress",
        "params":{"token":token,"value":value}}),
    )
}

const REFRESH_ID: &str = "microlite/diagnostics";

// The client already checks the edited buffer. Revisit other open reports
// in the same project after a quiet interval, without walking the workspace.
#[derive(Default)]
struct Diagnostics {
    push: Option<bool>,
    pull_refresh: bool,
    awaiting_reply: bool,
    roots: Vec<String>,
    reports: BTreeMap<String, Value>,
    pending: BTreeMap<String, i64>,
    due: Option<Instant>,
}

impl Diagnostics {
    fn initialize(&mut self, params: &Value) {
        let caps = &params["capabilities"];
        let text = &caps["textDocument"];
        let publish = &text["publishDiagnostics"];
        // Some clients such as Helix only consume publishDiagnostics.
        if text["diagnostic"].is_object() {
            self.pull_refresh = caps["workspace"]["diagnostics"]["refreshSupport"] == true;
        } else if publish.is_object() {
            self.push = Some(publish["versionSupport"] == true);
        }
        self.roots = params["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| f["uri"].as_str())
            .map(|root| format!("{}/", root.trim_end_matches('/')))
            .collect();
    }

    fn invalidate(&mut self, server: &Server, changed: Option<&str>) {
        if self.reports.is_empty() {
            return;
        }
        let folder = |uri: &str| {
            self.roots
                .iter()
                .filter(|root| uri.starts_with(*root) || uri == root.trim_end_matches('/'))
                .max_by_key(|root| root.len())
        };
        let root = changed.and_then(folder);
        for (uri, version) in server.open_versions() {
            if Some(uri) != changed
                && self.reports.contains_key(uri)
                && (root.is_none() || root == folder(uri))
            {
                self.pending.insert(uri.to_owned(), version);
                self.due = Some(Instant::now() + Duration::from_millis(150));
            }
        }
    }

    fn observe(&mut self, server: &Server, method: &str, params: &Value, published: Value) {
        if !self.pull_refresh && self.push.is_none() {
            return;
        }
        let uri = params["textDocument"]["uri"].as_str();
        match method {
            "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose" => {
                let Some(uri) = uri else { return };
                if method == "textDocument/didClose" {
                    self.pending.remove(uri);
                    self.reports.remove(uri);
                } else if self.push.is_some() {
                    self.pending.remove(uri);
                    self.reports.insert(uri.into(), published);
                }
                self.invalidate(server, Some(uri));
            }
            "textDocument/diagnostic" if self.pull_refresh => {
                // Only refresh clients that have actually pulled this document.
                if let Some(uri) = uri
                    && server.open_versions().any(|(key, _)| key == uri)
                {
                    self.reports.insert(uri.into(), Value::Null);
                    self.pending.remove(uri);
                }
            }
            "microlite/selectEntrypoint" | "microlite/beginExpansions" | "microlite/expansions" => {
                self.invalidate(server, params["rootUri"].as_str())
            }
            "textDocument/didSave" | "microlite/file" => {
                self.invalidate(server, uri.or_else(|| params["uri"].as_str()))
            }
            _ => {}
        }
    }

    fn wait(&self) -> Option<Duration> {
        if self.awaiting_reply || self.pending.is_empty() {
            return None;
        }
        Some(self.due?.saturating_duration_since(Instant::now()))
    }

    // At most one check per idle turn. A queued edit always goes first.
    fn refresh(
        &mut self,
        server: &mut Server,
        inputs: &mut native_inputs::Inputs,
        output: &mut impl Write,
    ) -> io::Result<()> {
        if self.wait() != Some(Duration::ZERO) {
            return Ok(());
        }
        if self.pull_refresh {
            self.awaiting_reply = true;
            self.pending.clear();
            return write_message(
                output,
                &json!({"jsonrpc":"2.0","id":REFRESH_ID,
                "method":"workspace/diagnostic/refresh"}),
            );
        }
        if let Some((uri, version)) = self.pending.pop_first()
            && let Some(mut response) = inputs.request(
                server,
                json!({"id":0,"method":"textDocument/diagnostic",
                "params":{"textDocument":{"uri":uri}}}),
            )
            && let Some(items) = response.pointer_mut("/result/items")
            && self.reports.get(&uri) != Some(items)
        {
            let mut params = json!({"uri":uri,"diagnostics":items});
            if self.push == Some(true) {
                params["version"] = version.into();
            }
            self.reports.insert(uri, items.take());
            write_message(
                output,
                &json!({"jsonrpc":"2.0",
                "method":"textDocument/publishDiagnostics","params":params}),
            )?;
        }
        Ok(())
    }
}

fn serve(macros: bool) -> io::Result<()> {
    // Only stdin blocks. Bound the queue and give incoming edits priority
    // between small batches of disk files.
    let (tx, rx) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            match read_frame(&mut stdin) {
                Ok(Some(message)) => {
                    if tx.send(Ok(message)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    break;
                }
            }
        }
    });

    enum State {
        Starting,
        Running,
        Shutdown,
    }
    let mut state = State::Starting;
    let mut builds = native_macros::Builds::default();
    let mut inputs = native_inputs::Inputs::default();
    let mut diagnostics = Diagnostics::default();
    let mut building = false;
    let mut indicator = Progress::Off;
    let mut indexed = 0;
    let mut complete_on_finish = false;
    let mut server = Server::default();
    let mut output = io::stdout().lock();
    let mut pending = files(Vec::new()).peekable();
    let mut stdlib = stdlib_files(Value::Bool(false), vec![]).peekable();
    loop {
        for entry in stdlib.by_ref().take(2) {
            if entry.is_ok_and(|(root, path)| index(&mut server, &path, Some(&root))) {
                indexed += 1;
            } else {
                complete_on_finish = false;
            }
        }
        for file in pending.by_ref().take(8) {
            if file.is_ok_and(|path| index(&mut server, &path, None)) {
                indexed += 1;
            } else {
                complete_on_finish = false;
            }
        }
        let indexing = stdlib.peek().is_some() || pending.peek().is_some();
        if !indexing && complete_on_finish {
            indexing_state(&mut server, false);
            diagnostics.invalidate(&server, None);
            complete_on_finish = false;
        }
        indicator.update(&mut output, indexed, indexing)?;
        if !indexing {
            let active = builds.poll(&mut server);
            if active != building {
                building = active;
                diagnostics.invalidate(&server, None);
            }
        }
        if inputs.poll(&mut server) | inputs.generators.poll(&mut server) {
            diagnostics.invalidate(&server, None);
        }
        let wake = [
            diagnostics.wait(),
            inputs.wait(),
            inputs.generators.wait(),
            building.then_some(Duration::from_millis(25)),
        ]
        .into_iter()
        .flatten()
        .min();
        let bytes = if indexing {
            match rx.try_recv() {
                Ok(message) => message?,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else if let Some(wait) = wake {
            match rx.recv_timeout(wait) {
                Ok(message) => message?,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    diagnostics.refresh(&mut server, &mut inputs, &mut output)?;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(message) = rx.recv() else { break };
            message?
        };
        let Ok(mut message) = serde_json::from_slice::<Value>(&bytes) else {
            write_message(&mut output, &rpc_error(&Value::Null, -32700, "Parse error"))?;
            continue;
        };
        #[cfg(windows)]
        if let Some(params) = message.get_mut("params") {
            normalize_drives(params);
        }
        let Some(method) = message["method"].as_str() else {
            if message["id"] == REFRESH_ID {
                diagnostics.awaiting_reply = false;
                continue;
            }
            if message["id"] == INDEX_TOKEN {
                // Accept only a successful create response. A rejection,
                // duplicate or late reply must not trigger a JSON-RPC error.
                if matches!(indicator, Progress::Requested) {
                    indicator = if message.get("result") == Some(&Value::Null)
                        && message.get("error").is_none()
                    {
                        progress(&mut output, "begin", indexed)?;
                        Progress::Active(indexed)
                    } else {
                        Progress::Off
                    };
                }
                continue;
            }
            write_message(
                &mut output,
                &rpc_error(&Value::Null, -32600, "Invalid request"),
            )?;
            continue;
        };
        let initialize = method == "initialize";
        // The client already owns request progress. Never wait for the
        // separate, server-initiated indexing indicator to be acknowledged.
        let reference_token = (method == "textDocument/references" && message.get("id").is_some())
            .then(|| &message["params"]["workDoneToken"])
            .filter(|token| token.is_string() || token.is_i64())
            .cloned();
        match (&state, method) {
            (State::Shutdown, "exit") => break,
            (_, "exit") => return Err(io::Error::other("exit before shutdown")),
            (State::Starting, "initialize") if message.get("id").is_some() => {
                if message["params"]["capabilities"]["window"]["workDoneProgress"] == true {
                    indicator = Progress::Ready;
                }
                let (roots, setting) = workspace(&mut message["params"]);
                diagnostics.initialize(&message["params"]);
                inputs = native_inputs::Inputs::new(&roots);
                if macros {
                    inputs.generators.folders = native_macros::Folder::all(&message["params"]);
                    builds = native_macros::Builds::new(&message["params"]);
                }
                stdlib = stdlib_files(setting, roots.clone()).peekable();
                pending = files(roots).peekable();
                indexing_state(&mut server, true);
                complete_on_finish = true;
                state = State::Running;
            }
            (State::Starting, _) => {
                if let Some(id) = message.get("id") {
                    write_message(
                        &mut output,
                        &rpc_error(id, -32002, "Server not initialized"),
                    )?;
                }
                continue;
            }
            (State::Shutdown, _) | (_, "initialize") => {
                if let Some(id) = message.get("id") {
                    write_message(&mut output, &rpc_error(id, -32600, "Invalid request"))?;
                }
                continue;
            }
            (State::Running, "initialized") => {
                builds.ready = true;
                inputs.generators.ready = macros;
                if matches!(indicator, Progress::Ready) && (indexing || indexed != 0) {
                    write_message(
                        &mut output,
                        &json!({"jsonrpc":"2.0","id":INDEX_TOKEN,
                        "method":"window/workDoneProgress/create","params":{"token":INDEX_TOKEN}}),
                    )?;
                    indicator = Progress::Requested;
                }
            }
            (_, "shutdown") if message.get("id").is_some() => {
                indicator.update(&mut output, indexed, false)?;
                indicator = Progress::Off;
                state = State::Shutdown;
                builds = native_macros::Builds::default();
                inputs = native_inputs::Inputs::default();
                diagnostics = Diagnostics::default();
                pending = files(Vec::new()).peekable();
                stdlib = stdlib_files(Value::Bool(false), vec![]).peekable();
            }
            _ => {
                if matches!(
                    method,
                    "microlite/macroRequests" | "microlite/macroInput" | "microlite/invalidateRuns"
                ) {
                    if let Some(id) = message.get("id") {
                        write_message(&mut output, &rpc_error(id, -32601, "Method not found"))?;
                    }
                    continue;
                }
                if message.get("id").is_none()
                    && inputs.observe(&mut server, method, &message["params"], &mut diagnostics)
                {
                    continue;
                }
                if macros
                    && method == "textDocument/didSave"
                    && let Some(file) = message["params"]["textDocument"]["uri"]
                        .as_str()
                        .and_then(file_path)
                {
                    builds.save(file);
                }
                if !update(&mut server, &message, &mut diagnostics, &inputs) {
                    indexing_state(&mut server, true);
                    diagnostics.invalidate(&server, None);
                    complete_on_finish = false;
                }
                let params = &message["params"];
                if let Some(versioned) = diagnostics.push
                    && message.get("id").is_none()
                    && matches!(
                        method,
                        "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
                    )
                {
                    if let Some(mut report) = server.sync_and_publish(method, params, versioned) {
                        if inputs.drain(&mut server)
                            && let Some(mut current) = inputs.request(
                                &mut server,
                                json!({"id":0, "method":"textDocument/diagnostic",
                                "params":{"textDocument":{"uri":params["textDocument"]["uri"]}}}),
                            )
                            && let Some(items) = current.pointer_mut("/result/items")
                        {
                            report["params"]["diagnostics"] = items.take();
                        }
                        write_message(&mut output, &report)?;
                        diagnostics.observe(
                            &server,
                            method,
                            params,
                            report["params"]["diagnostics"].take(),
                        );
                    }
                    continue;
                }
                diagnostics.observe(&server, method, params, Value::Null);
            }
        }
        if let Some(token) = &reference_token {
            work_done(
                &mut output,
                token,
                json!({"kind":"begin","title":"Microlite · Finding references…","cancellable":false}),
            )?;
        }
        let response = inputs.request(&mut server, message);
        if let Some(token) = &reference_token {
            work_done(&mut output, token, json!({"kind":"end"}))?;
        }
        if let Some(mut response) = response {
            if initialize {
                let capabilities = &mut response["result"]["capabilities"];
                capabilities["referencesProvider"] = json!({"workDoneProgress":true});
                if diagnostics.push.is_some() {
                    capabilities
                        .as_object_mut()
                        .unwrap()
                        .remove("diagnosticProvider");
                }
                if macros {
                    capabilities["textDocumentSync"] =
                        json!({"openClose":true,"change":1,"save":true});
                }
            }
            write_message(&mut output, &response)?;
        }
    }
    Ok(())
}

fn parse_location(location: &str) -> io::Result<(&str, usize, usize)> {
    let mut parts = location.rsplitn(3, ':');
    let mut coordinate = || parts.next()?.parse::<usize>().ok()?.checked_sub(1);
    let err = || io::Error::other("expected PATH:LINE:COLUMN with 1-based UTF-16 coordinates");
    let character = coordinate().ok_or_else(err)?;
    let line = coordinate().ok_or_else(err)?;
    let path = parts.next().filter(|s| !s.is_empty()).ok_or_else(err)?;
    Ok((path, line, character))
}

fn inspect(location: &str) -> io::Result<()> {
    let (path, line, character) = parse_location(location)?;
    let path = fs::canonicalize(path)?;
    if !path.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let text = fs::read_to_string(&path)?;
    let uri = Url::from_file_path(&path).map_err(|_| io::Error::other("invalid file path"))?;
    let parent = path.parent().unwrap();
    let root = parent
        .ancestors()
        .find(|dir| dir.join("shard.yml").is_file())
        .or_else(|| {
            parent
                .ancestors()
                .find(|dir| dir.join(".microlite.json").is_file())
        })
        .unwrap_or(parent);
    let mut server = Server::default();
    let root_uri = Url::from_file_path(root).map_err(|_| io::Error::other("invalid root path"))?;
    let mut params = json!({"rootUri":root_uri.as_str()});
    let (roots, setting) = workspace(&mut params);
    let mut inputs = native_inputs::Inputs::new(&roots);
    server.request(json!({"id":0,"method":"initialize","params":params}));
    for (root, file) in stdlib_files(setting, roots.clone()).flatten() {
        index(&mut server, &file, Some(&root));
    }
    for file in files(roots).flatten() {
        if file != path {
            index(&mut server, &file, None);
        }
    }
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri.as_str(), "text":text, "version":1, "languageId":"crystal"
        }}}),
    );
    let mut result = json!({});
    for (id, method) in [(1, "definition"), (2, "hover")] {
        let response = inputs.request(&mut server,json!({"id":id,"method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":uri.as_str()},"position":{"line":line,"character":character}}}))
            .ok_or_else(|| io::Error::other("missing response"))?;
        if let Some(error) = response.get("error") {
            return Err(io::Error::other(error.to_string()));
        }
        result[method] = response["result"].clone();
    }
    println!("{result:#}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_workspace_resolves_stdlib_without_requiring_entrypoints() {
        let root = env::temp_dir().join(format!("microlite config {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join(".microlite.json"), r#"{"stdlibPath":"sdk"}"#).unwrap();
        let uri = Url::from_file_path(&root).unwrap();
        let mut params = json!({"rootUri":uri.as_str()});
        workspace(&mut params);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            params["workspaceFolders"][0]["microlite"],
            json!({"stdlibPath":root.join("sdk")})
        );
    }

    #[test]
    fn workspace_scans_include_templates_and_report_failures_and_truncation() {
        let root = env::temp_dir().join(format!("microlite scan {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for name in ["view.html.ecr", "main.cr", "ignored.txt"] {
            fs::write(root.join(name), "").unwrap();
        }
        fs::create_dir(root.join("node_modules")).unwrap();
        fs::write(root.join("node_modules/hidden.cr"), "").unwrap();
        let mut paths = files(vec![root.clone()])
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        paths.sort();
        assert_eq!(paths, [root.join("main.cr"), root.join("view.html.ecr")]);
        assert!(files(vec![root.join("missing")]).next().unwrap().is_err());
        let mut scan = files(vec![root.join("main.cr"); 10_001]);
        assert!(scan.nth(9_999).unwrap().is_ok());
        assert!(scan.next().unwrap().is_err());
        assert!(scan.next().is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn progress_reports_are_batched_and_finish_exactly_once() {
        let mut bytes = vec![];
        let mut indicator = Progress::Active(8);
        for files in [16, 64, 72, 80] {
            indicator.update(&mut bytes, files, true).unwrap();
        }
        indicator.update(&mut bytes, 80, false).unwrap();
        indicator.update(&mut bytes, 80, false).unwrap();
        let mut input = bytes.as_slice();
        for (kind, count) in [("report", "72 files"), ("end", "80 files")] {
            let message: Value =
                serde_json::from_slice(&read_frame(&mut input).unwrap().unwrap()).unwrap();
            assert_eq!(message["method"], "$/progress");
            assert_eq!(
                message["params"]["value"],
                json!({"kind":kind,"message":count})
            );
        }
        assert!(input.is_empty());
    }

    #[test]
    fn frames_use_byte_length_and_do_not_consume_the_next_request() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &json!("🦀")).unwrap();
        write_message(&mut bytes, &json!(42)).unwrap();
        assert!(bytes.starts_with(b"Content-Length: 6\r\n\r\n"));
        let mut input = bytes.as_slice();
        assert_eq!(
            read_frame(&mut input).unwrap(),
            Some("\"🦀\"".as_bytes().to_vec())
        );
        assert_eq!(read_frame(&mut input).unwrap(), Some(b"42".to_vec()));
        assert!(read_frame(&mut input).unwrap().is_none());
    }

    #[test]
    fn accepts_extra_headers_and_rejects_bad_lengths() {
        let input = b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(
            read_frame(&mut input.as_slice()).unwrap(),
            Some(b"{}".to_vec())
        );
        assert!(read_frame(&mut b"Content-Length: -1\r\n\r\n".as_slice()).is_err());
        let excessive = format!("X: {}\r\nContent-Length: 2\r\n\r\n{{}}", "x".repeat(8192));
        assert!(read_frame(&mut excessive.as_bytes()).is_err());
    }

    #[test]
    fn drive_aliases_keep_the_case_and_encoding_of_every_path_component() {
        let mut params = json!({
            "rootUri":"file:///c%3A/My%20App",
            "workspaceFolders":[{"uri":"file:///c:/My%20App"}, {"uri":"file://host/C:/App"}],
            "textDocument":{"uri":"file:///c%3a/My%20App/Draft.cr"},
            "changes":[{"uri":"file:///d:/SDK/String.cr"}, {"uri":"file:///home/else.cr"}, {"uri":"untitled:d:/Edit"}]
        });
        normalize_drives(&mut params);
        assert_eq!(params["rootUri"], "file:///C:/My%20App");
        assert_eq!(params["workspaceFolders"][0]["uri"], params["rootUri"]);
        assert_eq!(params["workspaceFolders"][1]["uri"], "file://host/C:/App");
        assert_eq!(
            params["textDocument"]["uri"],
            "file:///C:/My%20App/Draft.cr"
        );
        assert_eq!(params["changes"][0]["uri"], "file:///D:/SDK/String.cr");
        assert_eq!(params["changes"][1]["uri"], "file:///home/else.cr");
        assert_eq!(params["changes"][2]["uri"], "untitled:d:/Edit");
    }

    #[test]
    fn splits_locations_from_the_right() {
        assert_eq!(
            parse_location(r"C:\path with spaces\source.cr:1:3").unwrap(),
            (r"C:\path with spaces\source.cr", 0, 2)
        );
        assert!(parse_location("file.cr:0:1").is_err());
    }
}
