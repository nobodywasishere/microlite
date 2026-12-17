//! Resolve only files requested by the live macro interpreter. The native
//! editor may forward watcher events, or none at all. In either case poll
//! just the active paths, including the ones that don't exist yet.
use super::{Server, Value, file_path, json, source};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Inputs {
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

fn reply(server: &mut Server, ticket: u64, state: &str, text: Option<&str>) {
    server.request(json!({"method":"microlite/macroInput",
        "params":{"ticket":ticket,"state":state,"text":text}}));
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
            (Stamp::Unavailable, _) => ("unavailable", None),
            (_, Some((_, text))) => ("file", text.as_deref()),
            (Stamp::File(real, len, _), _) => match read(real, *len) {
                Ok(contents) => {
                    disk = contents;
                    ("file", disk.as_deref())
                }
                Err(_) => ("unavailable", None),
            },
            (Stamp::Directory, None) => ("directory", None),
            (Stamp::Missing, None) => ("missing", None),
        };
        reply(server, ticket, state, text);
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

    // Retry only read-only queries. A small bound lets a macro compute its
    // next file name from the previous read without an unbounded I/O loop.
    pub fn request(&mut self, server: &mut Server, message: Value) -> Option<Value> {
        let method = message["method"].as_str()?;
        if message.get("id").is_none()
            || !(method.starts_with("textDocument/") || method == "workspace/symbol")
            || method.starts_with("textDocument/did")
        {
            return server.request(message);
        }
        let mut response = server.request(message.clone());
        for _ in 0..4 {
            if !self.drain(server) {
                break;
            }
            response = server.request(message.clone());
        }
        response
    }

    pub fn drain(&mut self, server: &mut Server) -> bool {
        let Some(mut response) =
            server.request(json!({"id":0,"method":"microlite/macroRequests","params":{}}))
        else {
            return false;
        };
        let mut changed = false;
        for req in response["result"].as_array_mut().into_iter().flatten() {
            let Some(ticket) = req["ticket"].as_u64() else {
                continue;
            };
            if req["kind"] == "drop" {
                self.watched.remove(&ticket);
                continue;
            }
            let (Some(path), Some(root)) = (
                req["uri"].as_str().and_then(file_path),
                req["rootUri"].as_str().and_then(file_path),
            ) else {
                continue;
            };
            if req["kind"] != "read"
                || !path.starts_with(&root)
                || !self.roots.contains_key(&root)
                || self.watched.len() >= 512
            {
                reply(server, ticket, "unavailable", None);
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
            changed |= watch.refresh(server, *ticket, self.open.get(&watch.path), false);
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

    // Only source buffers belong in the Crystal index. Clients that also
    // synchronize data files can still provide their unsaved contents.
    pub fn observe(
        &mut self,
        server: &mut Server,
        method: &str,
        params: &Value,
        diagnostics: &mut super::Diagnostics,
    ) -> bool {
        if method == "workspace/didChangeWatchedFiles" {
            for change in params["changes"].as_array().into_iter().flatten() {
                if let Some(path) = change["uri"].as_str().and_then(file_path)
                    && self.refresh(server, &path)
                {
                    diagnostics.invalidate(server, change["uri"].as_str());
                }
            }
        }
        let doc = &params["textDocument"];
        let Some(path) = doc["uri"].as_str().and_then(file_path) else {
            return false;
        };
        if source(&path, false) || !self.roots.keys().any(|root| path.starts_with(root)) {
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
