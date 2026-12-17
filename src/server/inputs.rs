//! External macro inputs. Queries only inspect the current snapshot. Hosts
//! drain requests afterwards and keep sending changes on the same ticket.
use super::{Project, Server};
use crate::{macros::Value as MacroValue, requires};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const MAX_WATCHES: usize = 512;
const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_TOTAL: usize = 16 * 1024 * 1024;

#[derive(Default, PartialEq)]
enum State {
    File(String),
    Directory,
    Present,
    Missing,
    #[default]
    Unknown,
}

impl State {
    fn bytes(&self) -> usize {
        match self {
            Self::File(text) => text.len(),
            _ => 0,
        }
    }

    fn value(&self, name: &str) -> Option<MacroValue> {
        use MacroValue::*;
        match (self, name) {
            (Self::Unknown, _) => None,
            (Self::Missing, "file_exists?") => Some(Bool(false)),
            (_, "file_exists?") => Some(Bool(true)),
            (Self::File(text), _) => Some(Str(text.clone())),
            (Self::Missing | Self::Directory, "read_file?") => Some(Nil),
            _ => None,
        }
    }
}

struct Watch {
    root: String,
    ticket: u64,
    state: State,
    consumers: HashSet<String>,
}

struct Invocation {
    root: String,
    ticket: u64,
    output: Option<String>,
}

#[derive(Default)]
pub(super) struct Cache {
    next: u64,
    requests: Vec<Value>,
    watches: HashMap<String, Watch>,
    runs: HashMap<(String, Vec<String>), Invocation>,
    // Edits to an indexed file can change its raw contents without changing
    // its declarations. In that case the declaration cache must also expire.
    indexed: HashSet<String>,
}

impl Cache {
    pub(super) fn drain(&mut self) -> Value {
        self.watches.retain(|uri, watch| {
            if !watch.consumers.is_empty() {
                return true;
            }
            self.requests
                .push(json!({"kind":"drop","uri":uri,"ticket":watch.ticket,"rootUri":watch.root}));
            false
        });
        Value::Array(std::mem::take(&mut self.requests))
    }

    // Delay unsubscribe until after re-evaluation so unchanged paths keep
    // their snapshots and a shared dependency survives edits to one caller.
    pub(super) fn forget(&mut self, uri: &str) {
        for w in self.watches.values_mut() {
            w.consumers.remove(uri);
        }
    }

    pub(super) fn changed(&mut self, uri: &str) -> bool {
        let before = self.runs.len();
        self.runs.retain(|(path, _), _| path != uri);
        if before != self.runs.len() {
            self.requests
                .retain(|r| r["kind"] != "run" || r["uri"] != uri);
            return true;
        }
        self.indexed.contains(uri) || self.watches.contains_key(uri)
    }

    // Only one entrypoint is active per workspace. A switch retires
    // every invocation and any in-flight requests for the old target.
    pub(super) fn invalidate_runs(&mut self, root: Option<&str>) -> bool {
        let before = self.runs.len();
        self.runs
            .retain(|_, run| root.is_some_and(|r| run.root != r));
        self.requests
            .retain(|r| r["kind"] != "run" || root.is_some_and(|uri| r["rootUri"] != uri));
        self.runs.len() != before
    }

    pub(super) fn reset(&mut self, root: Option<&str>) {
        self.invalidate_runs(root);
        self.indexed
            .retain(|uri| root.is_some_and(|r| !uri.starts_with(r)));
        self.watches.retain(|uri, w| {
            if root.is_some_and(|r| r != w.root) {
                return true;
            }
            self.requests
                .push(json!({"kind":"drop","ticket":w.ticket,"uri":uri,"rootUri":w.root}));
            false
        });
    }

    fn read(&mut self, root: &str, uri: String, name: &str, caller: &str) -> Option<MacroValue> {
        if let Some(w) = self.watches.get_mut(&uri) {
            w.consumers.insert(caller.to_owned());
            return w.state.value(name);
        }
        if self.watches.len() < MAX_WATCHES {
            self.next += 1;
            self.requests
                .push(json!({"kind":"read","ticket":self.next,"uri":uri,"rootUri":root}));
            self.watches.insert(
                uri,
                Watch {
                    root: root.into(),
                    ticket: self.next,
                    state: State::Unknown,
                    consumers: HashSet::from([caller.to_owned()]),
                },
            );
        }
        None
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Inputs<'a> {
    server: &'a Server,
    project: &'a Project,
    pub(crate) origin: &'a str,
}

impl Server {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn workspace_dirty(&self, root_uri: &str) -> bool {
        let root = format!("{}/", root_uri.trim_end_matches('/'));
        self.open
            .iter()
            .any(|(uri, f)| uri.starts_with(&root) && !self.matches_disk(uri, &f.doc))
    }

    pub(crate) fn inputs_for<'a>(&'a self, uri: &'a str) -> Option<Inputs<'a>> {
        Some(Inputs {
            server: self,
            origin: uri,
            project: Project::find(&self.projects, uri)?,
        })
    }

    pub(super) fn macro_input(&mut self, params: &Value) -> Option<Value> {
        let ticket = params["ticket"].as_u64()?;
        let cache = self.inputs.get_mut().unwrap();
        if let Some(run) = cache.runs.values_mut().find(|run| run.ticket == ticket) {
            let output = params["text"]
                .as_str()
                .filter(|s| params["state"] == "file" && s.len() <= crate::macros::GENERATOR_BYTES);
            if output == run.output.as_deref() {
                return Some(Value::Bool(false));
            }
            run.output = output.map(str::to_owned);
            self.clear_program();
            return Some(Value::Bool(true));
        }
        let used: usize = cache.watches.values().map(|w| w.state.bytes()).sum();
        let Some(watch) = cache.watches.values_mut().find(|w| w.ticket == ticket) else {
            return Some(Value::Bool(false));
        };
        let state = match params["state"].as_str()? {
            "file" if params["text"].is_null() => State::Present,
            "file" => {
                let text = params["text"].as_str()?;
                if text.len() > MAX_FILE || used - watch.state.bytes() + text.len() > MAX_TOTAL {
                    State::Unknown
                } else {
                    State::File(text.to_owned())
                }
            }
            "missing" => State::Missing,
            "directory" => State::Directory,
            "unavailable" | "error" | "pending" => State::Unknown,
            _ => return None,
        };
        if state == watch.state {
            return Some(Value::Bool(false));
        }
        watch.state = state;
        let root = watch.root.clone();
        self.invalidate_expansions(&root);
        self.clear_program();
        Some(Value::Bool(true))
    }
}

impl<'a> Inputs<'a> {
    // Only on a reflected body/location read does an edit to a method with
    // an unchanged signature invalidate the live macro graph.
    pub(crate) fn inspect(
        self,
        uri: &str,
        query: impl FnOnce(&crate::document::Document) -> Option<MacroValue>,
    ) -> Option<MacroValue> {
        self.server
            .inputs
            .lock()
            .unwrap()
            .indexed
            .insert(uri.to_owned());
        if let Some(open) = self.server.open.get(uri) {
            return query(&open.doc);
        }
        let source = self.server.sources.get(uri)?;
        query(&crate::document::Document::new(
            &mut crate::parser(),
            source.text.clone(),
            0,
        ))
    }

    pub(crate) fn at(self, origin: &'a str) -> Self {
        Self { origin, ..self }
    }

    pub(crate) fn generator(self, path: &str) -> Option<String> {
        if path.is_empty() || path.len() > 4096 || path.contains(['\0', '*']) {
            return None;
        }
        if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
            let relative = requires::project_path(&self.project.root, path)?;
            let origin = &self.project.root;
            return self
                .server
                .project_imports(origin, &format!("./{relative}"), Some(self.project))
                .into_iter()
                .next();
        }
        let mut files = self
            .server
            .project_imports(self.origin, path, Some(self.project));
        (files.len() == 1).then(|| files.remove(0))
    }

    pub(crate) fn ecr(self, uri: &str) -> bool {
        self.server
            .stdlib_root
            .as_deref()
            .is_some_and(|sdk| uri.strip_prefix(sdk) == Some("ecr/process.cr"))
    }

    pub(crate) fn run(self, uri: String, argv: Vec<String>) -> Option<String> {
        let root = &self.project.root;
        if Project::find(&self.server.projects, &uri)?.root != *root
            || !self.server.sources.contains_key(&uri)
            || self
                .server
                .open
                .get(&uri)
                .is_some_and(|f| !self.server.matches_disk(&uri, &f.doc))
            || argv.len() > 128
            || argv.iter().any(|s| s.contains('\0'))
            || argv.iter().map(String::len).sum::<usize>() > crate::macros::GENERATOR_BYTES
        {
            return None;
        }
        let mut cache = self.server.inputs.lock().unwrap();
        let key = (uri, argv);
        if let Some(run) = cache.runs.get(&key) {
            return run.output.clone();
        }
        if cache.runs.len() < 128 {
            let target = &self.project.program().target;
            cache.next += 1;
            let ticket = cache.next;
            cache.requests.push(
                json!({"kind":"run","rootUri":root,"uri":key.0,"ticket":ticket,"argv":key.1,
                "flags":target.flags,"crystalVersion":target.crystal_version}),
            );
            cache.runs.insert(
                key,
                Invocation {
                    root: root.clone(),
                    ticket,
                    output: None,
                },
            );
        }
        None
    }

    pub(crate) fn read(self, caller: &str, name: &str, path: &str) -> Option<MacroValue> {
        if path.is_empty() || path.len() > 4096 || path.contains('\0') {
            return None;
        }
        let root = &self.project.root;
        let relative = requires::project_path(root, path)?;
        let candidates: Vec<_> = requires::spellings(&relative)
            .map(|s| format!("{root}{s}"))
            .collect();
        let uri = candidates.first()?;
        if Project::find(&self.server.projects, uri)?.root != *root {
            return None;
        }
        for key in &candidates {
            if let Some(text) = self
                .server
                .open
                .get(key)
                .map(|f| &f.doc.text)
                .or_else(|| self.server.sources.get(key).map(|s| &s.text))
            {
                self.server
                    .inputs
                    .lock()
                    .unwrap()
                    .indexed
                    .insert(key.clone());
                return match name {
                    "file_exists?" => Some(MacroValue::Bool(true)),
                    _ if text.len() <= MAX_FILE => Some(MacroValue::Str(text.clone())),
                    _ => None,
                };
            }
        }
        self.server
            .inputs
            .lock()
            .unwrap()
            .read(root, uri.clone(), name, caller)
    }
}
