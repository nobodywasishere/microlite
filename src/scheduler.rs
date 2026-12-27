//! Run native requests serially, interleaving edits with indexing and background work.
use super::{
    Server, Url, Value, disk_file, file_path, files, index, indexed_file, json, native_inputs,
    native_macros, ordered_stdlib, rpc_error,
    transport::{Frame, Request, write_message},
    workspace,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, Write},
    iter::Peekable,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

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
            && indexed_file(&path, false)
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
const WATCH_ID: &str = "microlite/workspace-files";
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
const HINTS_ID: &str = "microlite/inlayHints";

// The client already checks the edited buffer. Revisit other open reports
// in the same project after a quiet interval, without walking the workspace.
#[derive(Default)]
pub(super) struct Diagnostics {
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

    pub(super) fn invalidate(&mut self, server: &Server, changed: Option<&str>) {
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
            "microlite/selectEntrypoint" => self.invalidate(server, params["rootUri"].as_str()),
            "textDocument/didSave" => {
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

// User actions precede whole-workspace searches and automatic refreshes.
// The first equal-priority request wins. An edit or control frame always
// ends the group, so a read cannot observe a future version of a document.
fn priority(request: &Request) -> u8 {
    match request.message["method"].as_str() {
        Some(
            "textDocument/diagnostic" | "textDocument/inlayHint" | "textDocument/documentLink",
        ) => 2,
        Some("workspace/symbol" | "textDocument/references" | "textDocument/rename") => 1,
        _ => 0,
    }
}

fn frame_priority(frame: &Frame) -> Option<u8> {
    let request = frame.as_ref().ok()?.as_ref().ok()?;
    request.cancelled.as_ref().map(|_| priority(request))
}

struct Scheduler<W> {
    output: W,
    rx: mpsc::Receiver<Frame>,
    server: Server,
    diagnostics: Diagnostics,
    inputs: native_inputs::Inputs,
    builds: native_macros::Builds,
    macros: bool,
    building: bool,
    indicator: Progress,
    indexed: usize,
    // Set only while scanning. A failed read must still release waiting
    // queries once both iterators finish.
    scan_ok: Option<bool>,
    replay: Option<Vec<microlite::Expansion>>,
    project_cache: Option<PathBuf>,
    queued: VecDeque<Frame>,
    // Renames wait for the scan. Incomplete navigation gets one short
    // retry window, sharing the same cancellation and edit handling.
    retry_until: Option<Instant>,
    deferred: VecDeque<Request>,
    // Ask the client to request hints again once indexing finishes.
    hint_refresh: bool,
}

pub(super) fn run(
    macros: bool,
    replay: Option<Vec<microlite::Expansion>>,
    rx: mpsc::Receiver<Frame>,
    output: impl Write,
) -> io::Result<()> {
    Scheduler {
        output,
        rx,
        server: Server::default(),
        diagnostics: Diagnostics::default(),
        inputs: native_inputs::Inputs::default(),
        builds: native_macros::Builds::default(),
        macros,
        building: false,
        indicator: Progress::Off,
        indexed: 0,
        scan_ok: None,
        replay,
        project_cache: None,
        queued: VecDeque::new(),
        deferred: VecDeque::new(),
        retry_until: None,
        hint_refresh: false,
    }
    .run()
}

impl<W: Write> Scheduler<W> {
    fn run(&mut self) -> io::Result<()> {
        enum State {
            Starting,
            Running,
            Shutdown,
        }
        let mut state = State::Starting;
        let mut register_watchers = false;
        let mut pending = files(Vec::new()).peekable();
        let imports = super::Imports::new();
        let mut stdlib = ordered_stdlib(Value::Bool(false), vec![], Some(&imports)).peekable();
        while let Some((mut request, indexing)) = self.next(&mut stdlib, &mut pending, &imports)? {
            let message = &mut request.message;
            #[cfg(windows)]
            if let Some(params) = message.get_mut("params") {
                super::normalize_drives(params);
            }
            let Some(method) = message["method"].as_str() else {
                self.reply(message)?;
                continue;
            };
            match (&state, method) {
                (State::Shutdown, "exit") => break,
                (_, "exit") => return Err(io::Error::other("exit before shutdown")),
                (State::Starting, "initialize") if message.get("id").is_some() => {
                    if message["params"]["capabilities"]["window"]["workDoneProgress"] == true {
                        self.indicator = Progress::Ready;
                    }
                    self.hint_refresh = message["params"]["capabilities"]["workspace"]["inlayHint"]
                        ["refreshSupport"]
                        == true;
                    let (roots, setting) = workspace(&mut message["params"]);
                    register_watchers = !roots.is_empty()
                        && message["params"]["capabilities"]["workspace"]["didChangeWatchedFiles"]
                            ["dynamicRegistration"]
                            == true;
                    let _ = writeln!(
                        io::stderr(),
                        "Microlite {}: roots={}, macros={}",
                        env!("CARGO_PKG_VERSION"),
                        roots.len(),
                        self.macros
                    );
                    self.diagnostics.initialize(&message["params"]);
                    self.inputs = native_inputs::Inputs::new(&roots);
                    if self.macros {
                        self.inputs.generators.folders =
                            native_macros::Folder::all(&message["params"]);
                        self.builds = native_macros::Builds::new(&message["params"]);
                    }
                    stdlib = ordered_stdlib(setting, roots.clone(), Some(&imports)).peekable();

                    self.server.begin_indexing();
                    self.scan_ok = Some(true);
                    state = State::Running;
                    self.respond(request, false)?;
                    self.project_cache = super::cache::load_project(&mut self.server, &roots);
                    pending = files(roots).peekable();
                    if stdlib.peek().is_some() {
                        super::cache::load_sdk(&mut self.server);
                        self.server.defer_sdk();
                    }
                    continue;
                }
                (State::Starting, _) => {
                    if let Some(id) = message.get("id") {
                        write_message(
                            &mut self.output,
                            &rpc_error(id, -32002, "Server not initialized"),
                        )?;
                    }
                    continue;
                }
                (State::Shutdown, _) | (_, "initialize") => {
                    if let Some(id) = message.get("id") {
                        write_message(&mut self.output, &rpc_error(id, -32600, "Invalid request"))?;
                    }
                    continue;
                }
                (State::Running, "initialized") => {
                    if std::mem::take(&mut register_watchers) {
                        write_message(
                            &mut self.output,
                            &json!({
                                "jsonrpc":"2.0", "id":WATCH_ID, "method":"client/registerCapability",
                                "params":{"registrations":[{
                                    "id":WATCH_ID, "method":"workspace/didChangeWatchedFiles",
                                    "registerOptions":{"watchers":[
                                        {"globPattern":"**/*.cr"},
                                        {"globPattern":"**/*.ecr"},
                                        {"globPattern":"**/*.jbuilder"},
                                        {"globPattern":"**/shard.yml"}
                                    ]}
                                }]}
                            }),
                        )?;
                    }
                    self.builds.ready = true;
                    self.inputs.generators.ready = self.macros;
                    if matches!(self.indicator, Progress::Ready) && (indexing || self.indexed != 0)
                    {
                        write_message(
                            &mut self.output,
                            &json!({"jsonrpc":"2.0","id":INDEX_TOKEN,
                                "method":"window/workDoneProgress/create","params":{"token":INDEX_TOKEN}}),
                        )?;
                        self.indicator = Progress::Requested;
                    }
                }
                (_, "shutdown") if message.get("id").is_some() => {
                    self.cancel_deferred(|_| true, -32800, "Server shutting down")?;
                    self.scan_ok = None;
                    self.indicator
                        .update(&mut self.output, self.indexed, false)?;
                    self.indicator = Progress::Off;
                    state = State::Shutdown;
                    self.builds = native_macros::Builds::default();
                    self.inputs = native_inputs::Inputs::default();
                    self.diagnostics = Diagnostics::default();
                    pending = files(Vec::new()).peekable();
                    stdlib = ordered_stdlib(Value::Bool(false), vec![], Some(&imports)).peekable();
                }
                _ if (indexing || !self.deferred.is_empty()) && Server::waits_for_index(method) => {
                    if message.get("id").is_some() {
                        self.deferred.push_back(request);
                    }
                    continue;
                }
                _ if self.observe(method, message)? => continue,
                _ => {}
            }
            self.respond(request, indexing)?;
        }
        Ok(())
    }

    // A queued message always wins over a deferred diagnostic refresh.
    // While there are files to index, take only one batch between reads.
    fn next(
        &mut self,
        stdlib: &mut Peekable<impl Iterator<Item = io::Result<(Url, PathBuf)>>>,
        pending: &mut Peekable<impl Iterator<Item = io::Result<PathBuf>>>,
        imports: &super::Imports,
    ) -> io::Result<Option<(Request, bool)>> {
        loop {
            if self.retry_until.is_some_and(|end| Instant::now() >= end) {
                self.retry_until = None;
                while let Some(i) = self.deferred.iter().position(|r| {
                    !Server::waits_for_index(r.message["method"].as_str().unwrap_or_default())
                }) {
                    let request = self.deferred.remove(i).unwrap();
                    self.respond(request, false)?;
                }
            }
            if self.scan_ok.is_some() && self.indexed >= 32 {
                imports.get_or_init(|| self.server.sdk_imports());
            }
            // Reuse the same partial graph across a bounded burst of reads.
            // Indexing between them would invalidate every query's caches.
            let batch = self.scan_ok.is_some()
                && self
                    .queued
                    .front()
                    .is_some_and(|f| frame_priority(f) == Some(0));
            for entry in stdlib.by_ref().take(if batch { 0 } else { 2 }) {
                if entry.is_ok_and(|(root, path)| index(&mut self.server, &path, Some(&root))) {
                    self.indexed += 1;
                } else {
                    self.scan_ok = Some(false);
                }
            }
            for file in pending.by_ref().take(if batch { 0 } else { 8 }) {
                if file.is_ok_and(|path| index(&mut self.server, &path, None)) {
                    self.indexed += 1;
                } else {
                    self.scan_ok = Some(false);
                }
            }
            let indexing = stdlib.peek().is_some() || pending.peek().is_some();
            let wake = self.poll(indexing)?;
            // Check for edits and cancellations even at the final batch
            // boundary and between expensive queries.
            let queued = !self.queued.is_empty();
            let frame = if let Some(frame) = self.queued.pop_front() {
                frame?
            } else if indexing || !self.deferred.is_empty() {
                // Answer requests between batches, from what is indexed so far.
                // Once indexing ends, read what has already arrived before
                // answering held renames, so an edit or cancellation wins.
                match self.rx.try_recv() {
                    Ok(message) => message?,
                    Err(_) if !indexing => {
                        let request = self.deferred.pop_front().unwrap();
                        self.respond(request, false)?;
                        continue;
                    }
                    Err(mpsc::TryRecvError::Empty) => continue,
                    // Finish the scan to answer held renames.
                    Err(mpsc::TryRecvError::Disconnected) if !self.deferred.is_empty() => continue,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            } else if let Some(wait) = wake {
                match self.rx.recv_timeout(wait) {
                    Ok(message) => message?,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        self.diagnostics.refresh(
                            &mut self.server,
                            &mut self.inputs,
                            &mut self.output,
                        )?;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(message) = self.rx.recv() else { break };
                message?
            };
            let Ok(request) = frame else {
                write_message(
                    &mut self.output,
                    &rpc_error(&Value::Null, -32700, "Parse error"),
                )?;
                continue;
            };
            if indexing && !queued && request.cancelled.is_some() && priority(&request) == 0 {
                self.queued.extend(self.rx.try_iter().take(23));
            }
            if !queued && !indexing && priority(&request) > 0 {
                // Never wait for a batch to fill. Drain it before starting the
                // next so a stream of hovers can't starve an older search.
                self.queued.push_back(Ok(Ok(request)));
                self.queued.extend(self.rx.try_iter().take(7));
                for reads in self
                    .queued
                    .make_contiguous()
                    .split_mut(|r| frame_priority(r).is_none())
                {
                    reads.sort_by_key(frame_priority);
                }
                continue;
            }
            return Ok(Some((request, indexing)));
        }
        Ok(None)
    }

    fn poll(&mut self, indexing: bool) -> io::Result<Option<Duration>> {
        self.indicator
            .update(&mut self.output, self.indexed, indexing)?;
        if !indexing && let Some(complete) = self.scan_ok.take() {
            if !complete {
                self.server.discard_index_caches();
            }
            super::cache::save_project(&mut self.server, self.project_cache.as_deref(), complete);
            self.server.finish_indexing(complete);
            // Offline benchmarks supply a snapshot at launch. Only install it
            // once the workspace sources used to validate its records exist.
            if let Some(records) = self.replay.take() {
                let [root] = self.diagnostics.roots.as_slice() else {
                    return Err(io::Error::other("expansion replay needs one workspace"));
                };
                let installed = self
                    .server
                    .begin_expansions(root)
                    .and_then(|ticket| self.server.install_expansions(root, ticket, &records));
                if installed != Some(true) {
                    return Err(io::Error::other("invalid expansion snapshot or target"));
                }
            }
            let _ = writeln!(
                io::stderr(),
                "Microlite: indexed {} files, complete={complete}",
                self.indexed
            );
            if complete {
                self.diagnostics.invalidate(&self.server, None);
            }
            if self.hint_refresh {
                write_message(
                    &mut self.output,
                    &json!({"jsonrpc":"2.0","id":HINTS_ID,"method":"workspace/inlayHint/refresh"}),
                )?;
            }
        }
        if !indexing {
            let active = self.builds.poll(&mut self.server);
            if active != self.building {
                self.building = active;
                self.diagnostics.invalidate(&self.server, None);
            }
        }
        if self.inputs.poll(&mut self.server) | self.inputs.generators.poll(&mut self.server) {
            self.diagnostics.invalidate(&self.server, None);
        }
        Ok([
            self.diagnostics.wait(),
            self.inputs.wait(),
            self.inputs.generators.wait(),
            self.building.then_some(Duration::from_millis(25)),
        ]
        .into_iter()
        .flatten()
        .min())
    }

    fn reply(&mut self, message: &Value) -> io::Result<()> {
        if message["id"] == WATCH_ID {
            if let Some(error) = message.get("error") {
                let _ = writeln!(
                    io::stderr(),
                    "Microlite file watcher registration failed: {error}"
                );
            }
            return Ok(());
        }
        if message["id"] == REFRESH_ID {
            self.diagnostics.awaiting_reply = false;
            return Ok(());
        }
        if message["id"] == HINTS_ID {
            return Ok(());
        }
        if message["id"] == INDEX_TOKEN {
            // Accept only a successful create response. A rejection,
            // duplicate or late reply must not trigger a JSON-RPC error.
            if matches!(self.indicator, Progress::Requested) {
                self.indicator = if message.get("result") == Some(&Value::Null)
                    && message.get("error").is_none()
                {
                    progress(&mut self.output, "begin", self.indexed)?;
                    Progress::Active(self.indexed)
                } else {
                    Progress::Off
                };
            }
            return Ok(());
        }
        write_message(
            &mut self.output,
            &rpc_error(&Value::Null, -32600, "Invalid request"),
        )
    }

    // Return true for messages handled entirely by the native host.
    fn cancel_deferred(
        &mut self,
        matches: impl Fn(&Value) -> bool,
        code: i32,
        reason: &str,
    ) -> io::Result<()> {
        for request in self.deferred.iter().filter(|r| matches(&r.message)) {
            write_message(
                &mut self.output,
                &rpc_error(&request.message["id"], code, reason),
            )?;
        }
        self.deferred.retain(|r| !matches(&r.message));
        Ok(())
    }

    fn observe(&mut self, method: &str, message: &Value) -> io::Result<bool> {
        if !self.deferred.is_empty() && message.get("id").is_none() {
            let params = &message["params"];
            if method == "$/cancelRequest"
                && self
                    .deferred
                    .iter()
                    .any(|r| r.message["id"] == params["id"])
            {
                self.cancel_deferred(|r| r["id"] == params["id"], -32800, "Request cancelled")?;
                return Ok(true);
            }
            if matches!(
                method,
                "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
            ) && let Some(uri) = params["textDocument"]["uri"].as_str()
            {
                // The server ignores out-of-order changes. They must not
                // cancel a rename for the newer buffer either.
                let version = params["textDocument"]["version"].as_i64();
                if method != "textDocument/didChange"
                    || self
                        .server
                        .open_versions()
                        .any(|(key, v)| key == uri && version > Some(v))
                {
                    self.cancel_deferred(
                        |r| r["params"]["textDocument"]["uri"] == uri,
                        -32801,
                        "Document changed during indexing",
                    )?;
                }
            }
        }
        if message.get("id").is_none()
            && self.inputs.observe(
                &mut self.server,
                method,
                &message["params"],
                &mut self.diagnostics,
            )
        {
            return Ok(true);
        }
        if self.macros
            && method == "textDocument/didSave"
            && let Some(file) = message["params"]["textDocument"]["uri"]
                .as_str()
                .and_then(file_path)
        {
            self.builds.save(file);
        }
        if !update(
            &mut self.server,
            message,
            &mut self.diagnostics,
            &self.inputs,
        ) {
            if let Some(ok) = &mut self.scan_ok {
                *ok = false;
            } else {
                self.server.finish_indexing(false);
            }
            self.diagnostics.invalidate(&self.server, None);
        }
        let params = &message["params"];
        if let Some(versioned) = self.diagnostics.push
            && message.get("id").is_none()
            && matches!(
                method,
                "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
            )
        {
            if let Some(mut report) = self.server.sync_and_publish(method, params, versioned) {
                if self.inputs.drain(&mut self.server)
                    && let Some(mut current) = self.inputs.request(
                        &mut self.server,
                        json!({"id":0, "method":"textDocument/diagnostic",
                        "params":{"textDocument":{"uri":params["textDocument"]["uri"]}}}),
                    )
                    && let Some(items) = current.pointer_mut("/result/items")
                {
                    report["params"]["diagnostics"] = items.take();
                }
                write_message(&mut self.output, &report)?;
                self.diagnostics.observe(
                    &self.server,
                    method,
                    params,
                    report["params"]["diagnostics"].take(),
                );
            }
            return Ok(true);
        }
        self.diagnostics
            .observe(&self.server, method, params, Value::Null);
        Ok(false)
    }

    fn respond(&mut self, mut request: Request, indexing: bool) -> io::Result<()> {
        let message = &request.message;
        let cancelled = &request.cancelled;
        if cancelled
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
        {
            return write_message(
                &mut self.output,
                &rpc_error(&message["id"], -32800, "Request cancelled"),
            );
        }
        let initialize = message["method"] == "initialize";
        // The client already owns request progress. Never wait for the
        // separate, server-initiated indexing indicator to be acknowledged.
        let reference_token = (message["method"] == "textDocument/references"
            && message.get("id").is_some())
        .then(|| &message["params"]["workDoneToken"])
        .filter(|token| token.is_string() || token.is_i64())
        .cloned();
        if let Some(token) = &reference_token {
            work_done(
                &mut self.output,
                token,
                json!({"kind":"begin","title":"Microlite · Finding references…","cancellable":true}),
            )?;
        }
        let retry = indexing
            && self.deferred.len() < 32
            && matches!(
                message["method"].as_str(),
                Some(
                    "textDocument/definition"
                        | "textDocument/typeDefinition"
                        | "textDocument/hover"
                )
            );
        let message = if retry {
            message.clone()
        } else {
            std::mem::take(&mut request.message)
        };
        let response =
            self.inputs
                .request_cancellable(&mut self.server, message, cancelled.clone());
        if let Some(token) = &reference_token {
            work_done(&mut self.output, token, json!({"kind":"end"}))?;
        }
        if let Some(mut response) = response {
            if retry
                && let Some(result) = response.get("result")
                && (result.is_null()
                    || result.as_array().is_some_and(Vec::is_empty)
                    || result["contents"]["value"]
                        .as_str()
                        .is_some_and(|v| v.ends_with(" : _")))
            {
                self.retry_until
                    .get_or_insert_with(|| Instant::now() + Duration::from_millis(100));
                self.deferred.push_back(request);
                return Ok(());
            }
            if initialize {
                let capabilities = &mut response["result"]["capabilities"];
                capabilities["referencesProvider"] = json!({"workDoneProgress":true});
                if self.diagnostics.push.is_some() {
                    capabilities
                        .as_object_mut()
                        .unwrap()
                        .remove("diagnosticProvider");
                }
                if self.macros {
                    capabilities["textDocumentSync"] =
                        json!({"openClose":true,"change":1,"save":true});
                }
            }
            write_message(&mut self.output, &response)?;
        }
        if self.server.sdk_cache_ready() {
            super::cache::save_sdk(&mut self.server, true);
        }
        super::cache::save_graph(&mut self.server, self.project_cache.as_deref());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{Reader, read_frame};

    #[test]
    fn incomplete_navigation_retries_on_the_current_open_buffer_only() {
        let root = std::env::temp_dir().join(format!("microlite retry {}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for name in include_str!("../stdlib.txt").lines().take(14) {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), "").unwrap();
        }
        std::fs::write(root.join("prelude.cr"), "require \"exception\"").unwrap();
        std::fs::write(root.join("exception.cr"), "class Later; end").unwrap();
        let doc = json!({"uri":"file:///editor.cr"});
        let at = json!({"textDocument":doc,"position":{"line":0,"character":2}});
        let (tx, rx) = mpsc::channel();
        let mut reader = Reader::default();
        for frame in [
            json!({"id":0,"method":"initialize","params":{"initializationOptions":{"stdlibPath":root}}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":doc["uri"],"version":1,"text":"Missing"}}}),
            json!({"id":1,"method":"textDocument/definition","params":at}),
            json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":doc["uri"],"version":2},"contentChanges":[{"text":"Later"}]}}),
            json!({"id":2,"method":"textDocument/hover","params":at}),
            json!({"method":"$/cancelRequest","params":{"id":2}}),
            json!({"id":"early","method":"textDocument/definition","params":at}),
            json!({"method":"initialized"}),
            json!({"id":"late","method":"textDocument/definition","params":at}),
        ] {
            tx.send(Ok(reader.decode(&serde_json::to_vec(&frame).unwrap())))
                .unwrap();
        }
        drop(tx);
        let mut bytes = Vec::new();
        run(false, None, rx, &mut bytes).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let mut input = bytes.as_slice();
        let mut replies = BTreeMap::new();
        while let Some(body) = read_frame(&mut input).unwrap() {
            let r: Value = serde_json::from_slice(&body).unwrap();
            assert!(replies.insert(r["id"].to_string(), r).is_none());
        }
        assert_eq!(replies["1"]["error"]["code"], -32801);
        assert_eq!(replies["2"]["error"]["code"], -32800);
        assert_eq!(
            replies["\"early\""]["result"],
            replies["\"late\""]["result"]
        );
        assert!(
            replies["\"early\""]["result"][0]["uri"]
                .as_str()
                .unwrap()
                .ends_with("/exception.cr")
        );
    }

    #[test]
    fn queries_are_answered_in_order_between_scan_batches() {
        // Preload the channel so every frame arrives between known batches.
        let root = std::env::temp_dir().join(format!("microlite queue {}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for i in 0..96 {
            std::fs::write(
                root.join(format!("{i}.cr")),
                format!("class Indexed{i}; end"),
            )
            .unwrap();
        }
        let uri = Url::from_file_path(&root).unwrap();
        let doc = json!({"uri":"untitled:sample"});
        let at = json!({"textDocument":doc,"position":{"line":0,"character":5}});
        let open = json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":doc["uri"],"version":1,"text":"def old; true; end"
        }}});
        let (tx, rx) = mpsc::channel();
        let mut reader = Reader::default();
        for frame in [
            json!({"id":0,"method":"initialize","params":{"rootUri":uri.as_str(),
                "initializationOptions":{"stdlibPath":false}}}),
            open.clone(),
            json!({"id":1,"method":"workspace/symbol","params":{"query":"Indexed"}}),
            json!({"id":"cancel","method":"textDocument/hover","params":at}),
            json!({"method":"$/cancelRequest","params":{"id":"cancel"}}),
            json!({"id":2,"method":"textDocument/definition","params":at}),
            json!({"method":"textDocument/didChange","params":{"textDocument":{
                "uri":doc["uri"],"version":2},"contentChanges":[{"text":"def edited; end"}]}}),
            json!({"id":3,"method":"textDocument/documentLink","params":{"textDocument":doc}}),
            json!({"method":"textDocument/didClose","params":{"textDocument":doc}}),
            open,
            json!({"id":4,"method":"textDocument/hover","params":at}),
            json!({"id":6,"method":"textDocument/hover","params":at}),
            // The last batch finishes just before the scheduler reads this.
            json!({"method":"$/cancelRequest","params":{"id":6}}),
            json!({"method":"textDocument/didChange","params":{"textDocument":{
                "uri":doc["uri"],"version":1},"contentChanges":[{"text":"ignored"}]}}),
            json!({"id":5,"method":"textDocument/documentSymbol","params":{"textDocument":doc}}),
        ] {
            tx.send(Ok(reader.decode(&serde_json::to_vec(&frame).unwrap())))
                .unwrap();
        }
        drop(tx);
        let mut bytes = Vec::new();
        let result = run(false, None, rx, &mut bytes);
        std::fs::remove_dir_all(root).unwrap();
        result.unwrap();
        let mut input = bytes.as_slice();
        let mut replies = Vec::new();
        while let Some(body) = read_frame(&mut input).unwrap() {
            replies.push(serde_json::from_slice::<Value>(&body).unwrap());
        }
        // Nothing waits for the scan. Each request is answered between
        // batches, from the files indexed so far.
        assert_eq!(
            replies.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
            [
                json!(0),
                json!(1),
                json!("cancel"),
                json!(2),
                json!(3),
                json!(4),
                json!(6),
                json!(5)
            ]
        );
        let symbols = replies[1]["result"].as_array().unwrap().len();
        assert!(symbols < 96, "{symbols} symbols before the scan finished");
        // A cancellation queued behind its request still wins.
        assert_eq!(replies[2]["error"]["code"], -32800);
        assert_eq!(replies[6]["error"]["code"], -32800);
        assert_eq!(replies[3]["result"][0]["uri"], "untitled:sample");
        assert_eq!(replies[5]["result"]["contents"]["value"], "def old : Bool");
        // The out-of-order change is ignored.
        assert_eq!(replies[7]["result"][0]["name"], "old");
    }

    #[test]
    fn renames_wait_for_the_scan_unless_cancelled_or_their_document_changes() {
        let root = std::env::temp_dir().join(format!("microlite renames {}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for i in 0..96 {
            std::fs::write(
                root.join(format!("{i}.cr")),
                format!("class Indexed{i}; end"),
            )
            .unwrap();
        }
        let uri = Url::from_file_path(&root).unwrap();
        let kept = Url::from_file_path(root.join("kept.cr")).unwrap();
        let kept = kept.as_str();
        let edited = Url::from_file_path(root.join("edited.cr")).unwrap();
        let edited = edited.as_str();
        let open = |name: &str| {
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":name,"version":1,"text":"total = 1\nputs total"
            }}})
        };
        let at = |name: &str| {
            json!({"textDocument":{"uri":name},"position":{"line":0,"character":0},
                "newName":"sum"})
        };
        let (tx, rx) = mpsc::channel();
        let mut reader = Reader::default();
        for frame in [
            json!({"id":0,"method":"initialize","params":{"rootUri":uri.as_str(),
                "initializationOptions":{"stdlibPath":false}}}),
            open(kept),
            open(edited),
            json!({"id":"kept","method":"textDocument/rename","params":at(kept)}),
            json!({"id":"prepare","method":"textDocument/prepareRename","params":at(kept)}),
            json!({"id":"cancelled","method":"textDocument/rename","params":at(kept)}),
            json!({"method":"$/cancelRequest","params":{"id":"cancelled"}}),
            json!({"id":"edited","method":"textDocument/rename","params":at(edited)}),
            json!({"method":"textDocument/didChange","params":{"textDocument":{
                "uri":edited,"version":2},"contentChanges":[{"text":"other = 2"}]}}),
            json!({"id":"hover","method":"textDocument/hover","params":at(kept)}),
        ] {
            tx.send(Ok(reader.decode(&serde_json::to_vec(&frame).unwrap())))
                .unwrap();
        }
        drop(tx);
        let mut bytes = Vec::new();
        let result = run(false, None, rx, &mut bytes);
        std::fs::remove_dir_all(root).unwrap();
        result.unwrap();
        let mut input = bytes.as_slice();
        let mut replies = Vec::new();
        while let Some(body) = read_frame(&mut input).unwrap() {
            replies.push(serde_json::from_slice::<Value>(&body).unwrap());
        }
        // The hover is answered during the scan, after the cancellation and
        // the edit settled their renames. The others wait for the scan.
        assert_eq!(
            replies.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
            [
                json!(0),
                json!("cancelled"),
                json!("edited"),
                json!("hover"),
                json!("kept"),
                json!("prepare"),
            ]
        );
        assert_eq!(replies[1]["error"]["code"], -32800);
        assert_eq!(replies[2]["error"]["code"], -32801);
        let change = &replies[4]["result"]["documentChanges"][0];
        assert_eq!(change["textDocument"]["uri"], kept);
        let edits = &change["edits"];
        assert_eq!(edits.as_array().map(Vec::len), Some(2), "{}", replies[4]);
        assert!(replies[5]["result"].is_object(), "{}", replies[5]);
    }

    #[test]
    fn clients_that_support_it_refresh_hints_after_the_scan() {
        let root = std::env::temp_dir().join(format!("microlite hints {}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("main.cr"), "class Main; end").unwrap();
        let uri = Url::from_file_path(&root).unwrap();
        for support in [true, false] {
            let (tx, rx) = mpsc::channel();
            let mut reader = Reader::default();
            let init = json!({"id":0,"method":"initialize","params":{"rootUri":uri.as_str(),
                "initializationOptions":{"stdlibPath":false},
                "capabilities":{"workspace":{"inlayHint":{"refreshSupport":support}}}}});
            tx.send(Ok(reader.decode(&serde_json::to_vec(&init).unwrap())))
                .unwrap();
            drop(tx);
            let mut bytes = Vec::new();
            run(false, None, rx, &mut bytes).unwrap();
            let mut input = bytes.as_slice();
            let mut refreshes = 0;
            while let Some(body) = read_frame(&mut input).unwrap() {
                let message = serde_json::from_slice::<Value>(&body).unwrap();
                refreshes += usize::from(message["method"] == "workspace/inlayHint/refresh");
            }
            assert_eq!(refreshes, usize::from(support), "refreshSupport {support}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn queued_frames_keep_their_order_up_to_exit_or_a_reader_error() {
        for exit in [false, true] {
            let (tx, rx) = mpsc::channel();
            let mut reader = Reader::default();
            tx.send(Ok(reader.decode(b"{"))).unwrap();
            for message in [
                json!({"id":1,"method":"initialize","params":{"initializationOptions":{"stdlibPath":false}}}),
                json!({"id":2,"method":"shutdown"}),
            ] {
                tx.send(Ok(reader.decode(&serde_json::to_vec(&message).unwrap())))
                    .unwrap();
            }
            if exit {
                tx.send(Ok(reader.decode(br#"{"method":"exit"}"#))).unwrap();
            }
            tx.send(Err(io::ErrorKind::UnexpectedEof.into())).unwrap();
            drop(tx);

            let mut bytes = Vec::new();
            let result = run(false, None, rx, &mut bytes);
            if exit {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            }
            let mut input = bytes.as_slice();
            let mut next = || {
                serde_json::from_slice::<Value>(&read_frame(&mut input).unwrap().unwrap()).unwrap()
            };
            assert_eq!(next()["error"]["code"], -32700);
            assert_eq!(next()["id"], 1);
            assert_eq!(next()["id"], 2);
            assert!(input.is_empty());
        }
    }

    #[test]
    fn native_reads_follow_the_shared_host_order() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../tests/read-order.json")).unwrap();
        for case in cases {
            let mut reader = Reader::default();
            let mut reads: Vec<_> = case["queue"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(id, method)| {
                    Ok(reader.decode(
                        &serde_json::to_vec(&json!({"id":id,"method":method,"params":{}})).unwrap(),
                    ))
                })
                .collect();
            assert!(reads.iter().all(|frame| frame_priority(frame).is_some()));
            reads.sort_by_key(frame_priority);
            let order: Vec<_> = reads
                .iter()
                .map(|frame| &frame.as_ref().unwrap().as_ref().unwrap().message["id"])
                .collect();
            assert_eq!(json!(order), case["order"]);
        }
    }

    #[test]
    fn interactive_requests_pass_queued_searches_but_never_edits() {
        let (tx, rx) = mpsc::channel();
        let mut reader = Reader::default();
        let doc = json!({"uri":"untitled:sample"});
        let at = json!({"textDocument":doc,"position":{"line":0,"character":5}});
        for frame in [
            json!({"id":0,"method":"initialize","params":{"initializationOptions":{"stdlibPath":false}}}),
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":doc["uri"],"version":1,"text":"def old; true; end"
            }}}),
            json!({"id":1,"method":"textDocument/diagnostic","params":at}),
            json!({"id":2,"method":"workspace/symbol","params":{"query":"old"}}),
            json!({"id":3,"method":"textDocument/hover","params":at}),
            json!({"id":4,"method":"textDocument/documentSymbol","params":at}),
            json!({"method":"textDocument/didChange","params":{"textDocument":{
                "uri":doc["uri"],"version":2},"contentChanges":[{"text":"def edited; end"}]}}),
            json!({"id":5,"method":"workspace/symbol","params":{"query":"edited"}}),
            json!({"id":6,"method":"textDocument/documentSymbol","params":at}),
            json!({"id":"later","method":"textDocument/hover","params":at}),
            json!({"method":"$/cancelRequest","params":{"id":"later"}}),
        ] {
            tx.send(Ok(reader.decode(&serde_json::to_vec(&frame).unwrap())))
                .unwrap();
        }
        drop(tx);
        let mut bytes = Vec::new();
        run(false, None, rx, &mut bytes).unwrap();
        let mut input = bytes.as_slice();
        let mut replies = Vec::new();
        while let Some(body) = read_frame(&mut input).unwrap() {
            replies.push(serde_json::from_slice::<Value>(&body).unwrap());
        }
        assert_eq!(
            replies.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
            [
                json!(0),
                json!(3),
                json!(4),
                json!(2),
                json!(1),
                json!(6),
                json!("later"),
                json!(5)
            ]
        );
        assert_eq!(replies[1]["result"]["contents"]["value"], "def old : Bool");
        assert_eq!(replies[2]["result"][0]["name"], "old");
        assert_eq!(replies[3]["result"][0]["name"], "old");
        assert_eq!(replies[5]["result"][0]["name"], "edited");
        assert_eq!(replies[6]["error"]["code"], -32800);
        assert_eq!(replies[7]["result"][0]["name"], "edited");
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
}
