//! External macro inputs. Queries only inspect the current snapshot. Hosts
//! drain requests afterwards and keep sending changes on the same ticket.
use super::{AnalysisHost, ChangeSet, Project};
use super::{InputState, MacroAction, MacroRequest};
use crate::macros::{Inputs, MacroHost};
use crate::{macro_values::Value as MacroValue, requires};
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
    // External reads must be replayed so the host reinstalls its watches.
    pub(super) accessed: bool,
    next: u64,
    requests: Vec<MacroRequest>,
    watches: HashMap<String, Watch>,
    runs: HashMap<(String, Vec<String>), Invocation>,
    // Edits to an indexed file can change its raw contents without changing
    // its declarations. In that case the declaration cache must also expire.
    indexed: HashSet<String>,
}

impl Cache {
    pub(super) fn drain(&mut self) -> Vec<MacroRequest> {
        self.watches.retain(|uri, watch| {
            if !watch.consumers.is_empty() {
                return true;
            }
            self.requests.push(MacroRequest {
                action: MacroAction::Drop,
                uri: uri.to_owned(),
                ticket: watch.ticket,
                root_uri: watch.root.to_owned(),
            });
            false
        });
        std::mem::take(&mut self.requests)
    }

    // Delay unsubscribe until after re-evaluation so unchanged paths keep
    // their snapshots and a shared dependency survives edits to one caller.
    pub(super) fn forget(&mut self, uri: &str) -> bool {
        let mut removed = false;
        for w in self.watches.values_mut() {
            removed |= w.consumers.remove(uri);
        }
        removed
    }

    pub(super) fn changed(&mut self, uri: &str) -> bool {
        let before = self.runs.len();
        self.runs.retain(|(path, _), _| path != uri);
        if before != self.runs.len() {
            self.requests
                .retain(|r| !matches!(r.action, MacroAction::Run { .. }) || r.uri != uri);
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
        self.requests.retain(|r| {
            !matches!(r.action, MacroAction::Run { .. })
                || root.is_some_and(|uri| r.root_uri != uri)
        });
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
            self.requests.push(MacroRequest {
                action: MacroAction::Drop,
                uri: uri.to_owned(),
                ticket: w.ticket,
                root_uri: w.root.to_owned(),
            });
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
            self.requests.push(MacroRequest {
                action: MacroAction::Read,
                uri: uri.to_owned(),
                ticket: self.next,
                root_uri: root.to_owned(),
            });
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

impl AnalysisHost {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn workspace_dirty(&self, root_uri: &str) -> bool {
        let root = format!("{}/", root_uri.trim_end_matches('/'));
        self.workspace
            .open
            .iter()
            .any(|(uri, f)| uri.starts_with(&root) && !self.workspace.matches_disk(uri, &f.doc))
    }

    pub(crate) fn inputs_for<'a>(&'a self, uri: &'a str) -> Option<Inputs<'a>> {
        Some(Inputs {
            host: self,
            origin: uri,
            root: &Project::find(&self.programs.projects, uri)?.root,
        })
    }

    pub fn macro_requests(&mut self) -> Vec<MacroRequest> {
        self.macros.inputs.get_mut().unwrap().drain()
    }

    pub fn invalidate_runs(&mut self, root: &str) -> bool {
        let root = format!("{}/", root.trim_end_matches('/'));
        let changed = self
            .macros
            .inputs
            .get_mut()
            .unwrap()
            .invalidate_runs(Some(&root));
        if changed {
            self.invalidate(ChangeSet::Input(Some(&root)));
        }
        changed
    }

    pub fn macro_input(&mut self, ticket: u64, state: InputState, text: Option<&str>) -> bool {
        let cache = self.macros.inputs.get_mut().unwrap();
        if let Some(run) = cache.runs.values_mut().find(|run| run.ticket == ticket) {
            let output = text
                .filter(|s| state == InputState::File && s.len() <= crate::macros::GENERATOR_BYTES);
            if output == run.output.as_deref() {
                return false;
            }
            run.output = output.map(str::to_owned);
            self.invalidate(ChangeSet::Input(None));
            return true;
        }
        let used: usize = cache.watches.values().map(|w| w.state.bytes()).sum();
        let Some(watch) = cache.watches.values_mut().find(|w| w.ticket == ticket) else {
            return false;
        };
        let state = match state {
            InputState::File if text.is_none() => State::Present,
            InputState::File => {
                let text = text.unwrap();
                if text.len() > MAX_FILE || used - watch.state.bytes() + text.len() > MAX_TOTAL {
                    State::Unknown
                } else {
                    State::File(text.to_owned())
                }
            }
            InputState::Missing => State::Missing,
            InputState::Directory => State::Directory,
            InputState::Unavailable => State::Unknown,
        };
        if state == watch.state {
            return false;
        }
        watch.state = state;
        let root = watch.root.clone();
        self.invalidate(ChangeSet::Input(Some(&root)));
        true
    }
}

impl MacroHost for AnalysisHost {
    // Only on a reflected body/location read does an edit to a method with
    // an unchanged signature invalidate the live macro graph.
    fn inspect(
        &self,
        uri: &str,
        query: &dyn Fn(&crate::document::Document) -> Option<MacroValue>,
    ) -> Option<MacroValue> {
        {
            let mut cache = self.macros.inputs.lock().unwrap();
            cache.accessed = true;
            cache.indexed.insert(uri.to_owned());
        }
        if let Some(open) = self.workspace.open.get(uri) {
            return query(&open.doc);
        }
        let source = self.workspace.sources.get(uri)?;
        query(&crate::document::Document::new(
            &mut crate::parser(),
            source.text.clone(),
            0,
        ))
    }

    fn generator(&self, root: &str, origin: &str, path: &str) -> Option<String> {
        self.macros.inputs.lock().unwrap().accessed = true;
        if path.is_empty() || path.len() > 4096 || path.contains(['\0', '*']) {
            return None;
        }
        let project = self.programs.projects.iter().find(|p| p.root == root)?;
        if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
            let relative = requires::project_path(root, path)?;
            return self
                .project_imports(root, &format!("./{relative}"), Some(project))
                .into_iter()
                .next();
        }
        let mut files = self.project_imports(origin, path, Some(project));
        (files.len() == 1).then(|| files.remove(0))
    }

    fn ecr(&self, uri: &str) -> bool {
        self.workspace
            .stdlib_root
            .as_deref()
            .is_some_and(|sdk| uri.strip_prefix(sdk) == Some("ecr/process.cr"))
    }

    fn run(&self, root: &str, uri: String, argv: Vec<String>) -> Option<String> {
        let project = Project::find(&self.programs.projects, &uri)?;
        // The result depends on whether the generator has unsaved changes.
        // Saving, reverting or closing it must re-evaluate this macro.
        self.macros
            .inputs
            .lock()
            .unwrap()
            .indexed
            .insert(uri.clone());
        if project.root != root
            || !self.workspace.sources.contains_key(&uri)
            || self
                .workspace
                .open
                .get(&uri)
                .is_some_and(|f| !self.workspace.matches_disk(&uri, &f.doc))
            || argv.len() > 128
            || argv.iter().any(|s| s.contains('\0'))
            || argv.iter().map(String::len).sum::<usize>() > crate::macros::GENERATOR_BYTES
        {
            return None;
        }
        let mut cache = self.macros.inputs.lock().unwrap();
        let key = (uri, argv);
        if let Some(run) = cache.runs.get(&key) {
            return run.output.clone();
        }
        if cache.runs.len() < 128 {
            let target = &project.program().target;
            cache.next += 1;
            let ticket = cache.next;
            cache.requests.push(MacroRequest {
                root_uri: root.to_owned(),
                uri: key.0.clone(),
                ticket,
                action: MacroAction::Run {
                    argv: key.1.clone(),
                    flags: target.flags.clone(),
                    crystal_version: target.crystal_version.clone(),
                },
            });
            cache.runs.insert(
                key,
                Invocation {
                    root: root.to_owned(),
                    ticket,
                    output: None,
                },
            );
        }
        None
    }

    fn read(&self, root: &str, caller: &str, name: &str, path: &str) -> Option<MacroValue> {
        self.macros.inputs.lock().unwrap().accessed = true;
        if path.is_empty() || path.len() > 4096 || path.contains('\0') {
            return None;
        }
        let relative = requires::project_path(root, path)?;
        let candidates: Vec<_> = requires::spellings(&relative)
            .map(|s| format!("{root}{s}"))
            .collect();
        let uri = candidates.first()?;
        if Project::find(&self.programs.projects, uri)?.root != root {
            return None;
        }
        for key in &candidates {
            if let Some(text) = self
                .workspace
                .open
                .get(key)
                .map(|f| &f.doc.text)
                .or_else(|| self.workspace.sources.get(key).map(|s| &s.text))
            {
                // An edit can't change whether the file exists. Adding or
                // deleting it invalidates the program on its own.
                if name != "file_exists?" {
                    self.macros
                        .inputs
                        .lock()
                        .unwrap()
                        .indexed
                        .insert(key.clone());
                }
                return match name {
                    "file_exists?" => Some(MacroValue::Bool(true)),
                    _ if text.len() <= MAX_FILE => Some(MacroValue::Str(text.clone())),
                    _ => None,
                };
            }
        }
        self.macros
            .inputs
            .lock()
            .unwrap()
            .read(root, uri.clone(), name, caller)
    }
}
