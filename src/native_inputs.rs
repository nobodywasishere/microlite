//! Resolve only files requested by the live macro interpreter. The native
//! editor may forward watcher events, or none at all. In either case poll
//! just the active paths, including the ones that don't exist yet.
use super::{Server, Value, file_path, source};
use microlite::{InputState, MacroAction};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Inputs {
    pub generators: super::native_generators::Generators,
    dirty: BTreeSet<PathBuf>,
    roots: BTreeMap<PathBuf, PathBuf>,
    watched: BTreeMap<u64, Watch>,
    open: BTreeMap<PathBuf, (i64, Option<String>)>,
    next: Option<Instant>,
}

struct Watch {
    root: PathBuf,
    path: PathBuf,
    last: Option<Stamp>,
}

#[derive(PartialEq)]
enum Stamp {
    Unavailable,
    Missing,
    Directory,
    File(PathBuf, u64, SystemTime),
}

fn stamp(root: &Path, path: &Path) -> Stamp {
    // Check the nearest existing ancestor on misses too. An out-of-project
    // symlink must never select a `read_file?` branch, even after deletion.
    for candidate in path.ancestors() {
        match candidate.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => break,
            Ok(_) => {}
        }
        let Ok(real) = candidate.canonicalize() else {
            break;
        };
        if !real.starts_with(root) {
            break;
        }
        if candidate != path {
            return Stamp::Missing;
        }
        let Ok(meta) = real.metadata() else { break };
        if meta.is_dir() {
            return Stamp::Directory;
        }
        if meta.is_file()
            && let Ok(modified) = meta.modified()
        {
            return Stamp::File(real, meta.len(), modified);
        }
        break;
    }
    Stamp::Unavailable
}

fn read(path: &Path, len: u64) -> io::Result<Option<String>> {
    let file = fs::File::open(path)?;
    if len > MAX_BYTES {
        return Ok(None);
    }
    let mut bytes = vec![];
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(if bytes.len() as u64 > MAX_BYTES {
        None
    } else {
        String::from_utf8(bytes).ok()
    })
}

impl Watch {
    fn refresh(
        &mut self,
        server: &mut Server,
        ticket: u64,
        overlay: Option<&(i64, Option<String>)>,
        force: bool,
    ) -> bool {
        let current = stamp(&self.root, &self.path);
        if !force && self.last.as_ref() == Some(&current) {
            return false;
        }
        let disk;
        let (state, text) = match (&current, overlay) {
            (Stamp::Unavailable, _) => (InputState::Unavailable, None),
            (_, Some((_, text))) => (InputState::File, text.as_deref()),
            (Stamp::File(real, len, _), _) => match read(real, *len) {
                Ok(contents) => {
                    disk = contents;
                    (InputState::File, disk.as_deref())
                }
                Err(_) => (InputState::Unavailable, None),
            },
            (Stamp::Directory, None) => (InputState::Directory, None),
            (Stamp::Missing, None) => (InputState::Missing, None),
        };
        server.macro_input(ticket, state, text);
        self.last = Some(current);
        true
    }
}

impl Inputs {
    pub fn new(roots: &[PathBuf]) -> Self {
        Self {
            roots: roots
                .iter()
                .filter_map(|p| Some((p.clone(), p.canonicalize().ok()?)))
                .collect(),
            ..Self::default()
        }
    }

    // A watched source also becomes a raw macro input. Resolve it under
    // the original workspace before putting its contents in the disk index.
    // Standalone documents outside all workspaces remain editable as usual.
    pub fn index_target(&self, path: &Path) -> Option<PathBuf> {
        let Some((folder, root)) = self
            .roots
            .iter()
            .filter(|(folder, _)| path.starts_with(folder))
            .max_by_key(|(folder, _)| folder.components().count())
        else {
            return Some(path.to_owned());
        };
        // Apply the scan exclusions relative to the most specific root,
        // including when a symlink points into an excluded directory.
        let excluded = |relative: &Path| {
            relative
                .components()
                .any(|c| super::excluded_directory(c.as_os_str()))
        };
        if excluded(path.strip_prefix(folder).ok()?) {
            return None;
        }
        let real = path.canonicalize().ok()?;
        (!excluded(real.strip_prefix(root).ok()?)).then_some(real)
    }

    // Retry only read-only queries. A small bound lets a macro compute its
    // next file name from the previous read without an unbounded I/O loop.
    pub fn request(&mut self, server: &mut Server, message: Value) -> Option<Value> {
        self.request_cancellable(server, message, None)
    }

    pub fn request_cancellable(
        &mut self,
        server: &mut Server,
        message: Value,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Option<Value> {
        let method = message["method"].as_str()?;
        if method == "microlite/selectEntrypoint"
            && let Some(root) = message["params"]["rootUri"].as_str().and_then(file_path)
        {
            let response = server.request(message);
            if response.as_ref().is_none_or(|r| r["result"] == true) {
                self.generators.invalidate(server, &root, false);
                self.drain(server);
            }
            return response;
        }
        if message.get("id").is_none() || !Server::is_query(method) {
            return server.request(message);
        }
        let query = |server: &mut Server| match cancel.clone() {
            Some(flag) => {
                server.request_cancellable(message.clone(), move || flag.load(Ordering::Relaxed))
            }
            None => server.request(message.clone()),
        };
        self.retry(server, cancel.as_deref(), query)
    }

    pub fn retry<T>(
        &mut self,
        server: &mut Server,
        cancel: Option<&AtomicBool>,
        query: impl Fn(&mut Server) -> T,
    ) -> T {
        let mut response = query(server);
        for _ in 0..4 {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) || !self.drain(server) {
                break;
            }
            response = query(server);
        }
        response
    }

    pub fn drain(&mut self, server: &mut Server) -> bool {
        let mut changed = false;
        for req in server.macro_requests() {
            let ticket = req.ticket;
            if matches!(req.action, MacroAction::Drop) {
                self.watched.remove(&ticket);
                self.generators.cancel(ticket);
                continue;
            }
            let (Some(path), Some(root)) = (file_path(&req.uri), file_path(&req.root_uri)) else {
                continue;
            };
            if let MacroAction::Run {
                argv,
                crystal_version,
                ..
            } = req.action
            {
                if crystal_version.is_some()
                    || !self
                        .roots
                        .get(&root)
                        .is_some_and(|real| matches!(stamp(real, &path), Stamp::File(..)))
                    || self.dirty.iter().any(|p| p.starts_with(&root))
                    || self
                        .generators
                        .queue(server, ticket, argv, path, &root)
                        .is_none()
                {
                    server.macro_input(ticket, InputState::Unavailable, None);
                }
                continue;
            }
            if !path.starts_with(&root)
                || !self.roots.contains_key(&root)
                || self.watched.len() >= 512
            {
                server.macro_input(ticket, InputState::Unavailable, None);
                continue;
            }
            let mut watch = Watch {
                root: self.roots[&root].clone(),
                path,
                last: None,
            };
            watch.refresh(server, ticket, self.open.get(&watch.path), true);
            self.watched.insert(ticket, watch);
            self.next.get_or_insert_with(|| Instant::now() + INTERVAL);
            changed = true;
        }
        changed
    }

    pub fn wait(&self) -> Option<Duration> {
        if self.watched.is_empty() {
            return None;
        }
        Some(self.next?.saturating_duration_since(Instant::now()))
    }

    pub fn poll(&mut self, server: &mut Server) -> bool {
        if self.wait() != Some(Duration::ZERO) {
            return false;
        }
        self.next = Some(Instant::now() + INTERVAL);
        let mut changed = false;
        for (ticket, watch) in &mut self.watched {
            if watch.refresh(server, *ticket, self.open.get(&watch.path), false) {
                self.generators
                    .invalidate(server, &watch.path, source(&watch.path, true));
                changed = true;
            }
        }
        changed
    }

    fn refresh(&mut self, server: &mut Server, path: &Path) -> bool {
        let mut changed = false;
        for (ticket, watch) in &mut self.watched {
            if watch.path == path {
                changed |= watch.refresh(server, *ticket, self.open.get(path), true);
            }
        }
        changed
    }

    fn identical_on_disk(&self, path: &Path, text: &Value) -> bool {
        self.roots.iter().any(|(root, real)| {
            if path.starts_with(root)
                && let Stamp::File(file, len, _) = stamp(real, path)
                && let Some(saved) = read(&file, len).ok().flatten()
            {
                text.as_str() == Some(saved.as_str())
            } else {
                false
            }
        })
    }

    // Only source buffers belong in the Crystal index. Clients that also
    // synchronize data files can still provide their unsaved contents.
    pub fn observe(
        &mut self,
        server: &mut Server,
        method: &str,
        params: &Value,
        diagnostics: &mut super::scheduler::Diagnostics,
    ) -> bool {
        if method == "workspace/didChangeWatchedFiles" {
            for change in params["changes"].as_array().into_iter().flatten() {
                if let Some(path) = change["uri"].as_str().and_then(file_path) {
                    self.generators
                        .invalidate(server, &path, source(&path, true));
                    if self.refresh(server, &path) || self.generators.ready {
                        diagnostics.invalidate(server, change["uri"].as_str());
                    }
                }
            }
        }
        let doc = &params["textDocument"];
        let Some(path) = doc["uri"].as_str().and_then(file_path) else {
            return false;
        };
        if !self.roots.keys().any(|root| path.starts_with(root)) {
            return false;
        }
        if self.generators.ready {
            // Avoid re-running an arbitrary generator just because a client
            // opened or closed an unchanged buffer.
            let changed = match method {
                "textDocument/didChange" | "textDocument/didSave" => true,
                "textDocument/didOpen" => !self.identical_on_disk(&path, &doc["text"]),
                "textDocument/didClose" => {
                    self.dirty.contains(&path) || self.generators.dirty(server, &path)
                }
                _ => false,
            };
            if changed {
                let save = method == "textDocument/didSave";
                self.generators
                    .invalidate(server, &path, save && source(&path, true));
                diagnostics.invalidate(server, doc["uri"].as_str());
                if !source(&path, false) {
                    if save || method == "textDocument/didClose" {
                        self.dirty.remove(&path);
                    } else {
                        self.dirty.insert(path.clone());
                    }
                }
            }
        }
        if source(&path, false) {
            return false;
        }
        match method {
            "textDocument/didOpen" | "textDocument/didChange" => {
                let Some(version) = doc["version"].as_i64() else {
                    return true;
                };
                let text = if method == "textDocument/didOpen" {
                    doc["text"].as_str()
                } else {
                    if self.open.get(&path).is_none_or(|(v, _)| *v >= version) {
                        return true;
                    }
                    params["contentChanges"]
                        .as_array()
                        .and_then(|c| c.last())
                        .filter(|c| c.get("range").is_none())
                        .and_then(|c| c["text"].as_str())
                };
                self.open.insert(
                    path.clone(),
                    (
                        version,
                        text.filter(|s| s.len() as u64 <= MAX_BYTES)
                            .map(str::to_owned),
                    ),
                );
            }
            "textDocument/didClose" => {
                self.open.remove(&path);
            }
            "textDocument/didSave" => {}
            _ => return false,
        }
        if self.refresh(server, &path) {
            diagnostics.invalidate(server, doc["uri"].as_str());
        }
        true
    }
}
