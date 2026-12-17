//! Run native requests serially, interleaving edits with indexing and background work.
use super::{
    Server, Value, disk_file, file_path, files, index, indexing_state, json, native_inputs,
    native_macros, rpc_error, source, stdlib_files, transport::write_message, workspace,
};
use std::{
    collections::BTreeMap,
    io::{self, Write},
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

pub(super) fn run(
    macros: bool,
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    mut output: impl Write,
) -> io::Result<()> {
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
            super::normalize_drives(params);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::read_frame;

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
