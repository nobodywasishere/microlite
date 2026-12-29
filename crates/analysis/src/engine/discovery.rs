//! Reverse reachability is separate from the ordered, load-once traversal
//! used for analysis. Node numbers are local to one immutable topology.
use super::pool::{Expanded, Root, Withheld};
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    Production,
    Tool,
    Spec,
    Dependency,
}

#[derive(serde::Serialize)]
struct ProgramFile {
    edges: Vec<String>,
    incoming: Vec<String>,
    missing: Vec<String>,
    conditional: bool,
    current: Option<String>,
    size: usize,
    root: Option<&'static str>,
    purpose: String,
    closure: Option<usize>,
    memberships: Vec<String>,
    preferred: Option<String>,
    reason: Option<&'static str>,
}
#[derive(Default, serde::Serialize)]
struct ProgramReport {
    raw: usize,
    cycles: Vec<Vec<String>>,
    files: BTreeMap<String, ProgramFile>,
}

struct Node {
    path: String,
    owner: String,
    purpose: Purpose,
    out: Vec<usize>,
    incoming: Vec<usize>,
    missing: Vec<String>,
    conditional: bool,
    root: Option<&'static str>,
    priority: usize,
}

#[derive(Default)]
pub(super) struct Discovery {
    ids: HashMap<String, usize>,
    nodes: Vec<Node>,
    cycles: Vec<Vec<usize>>,
    recent: Mutex<VecDeque<(usize, Vec<usize>)>>,
}

impl Discovery {
    fn insert(&mut self, path: String, owner: String, purpose: Purpose) -> usize {
        let id = self.nodes.len();
        self.ids.insert(path.clone(), id);
        self.nodes.push(Node {
            path,
            owner,
            purpose,
            out: vec![],
            incoming: vec![],
            missing: vec![],
            conditional: false,
            root: None,
            priority: usize::MAX,
        });
        id
    }

    fn link(&mut self, a: usize, b: usize) {
        self.nodes[a].out.push(b);
        self.nodes[b].incoming.push(a);
    }

    fn walk(&self, start: usize, reverse: bool) -> HashSet<usize> {
        let mut seen = HashSet::new();
        let mut stack = vec![start];
        while let Some(i) = stack.pop() {
            if seen.insert(i) {
                let n = &self.nodes[i];
                stack.extend(if reverse { &n.incoming } else { &n.out });
            }
        }
        seen
    }

    // Iterative Kosaraju. Restrict only the SCC computation, never the
    // actual imports. A consumer in another shard cannot suppress a root.
    fn roots(&mut self) {
        let eligible = |a: usize, b: usize| {
            let (a, b) = (&self.nodes[a], &self.nodes[b]);
            a.owner == b.owner && a.purpose == b.purpose
        };
        let mut seen = vec![false; self.nodes.len()];
        let mut order = vec![];
        for start in 0..self.nodes.len() {
            let mut stack = vec![(start, false)];
            while let Some((i, exit)) = stack.pop() {
                if exit {
                    order.push(i);
                } else if !std::mem::replace(&mut seen[i], true) {
                    stack.push((i, true));
                    stack.extend(
                        self.nodes[i]
                            .out
                            .iter()
                            .filter(|&&j| eligible(i, j))
                            .map(|&j| (j, false)),
                    );
                }
            }
        }
        let mut component = vec![usize::MAX; seen.len()];
        let mut roots = vec![];
        for start in order.into_iter().rev() {
            if component[start] != usize::MAX {
                continue;
            }
            let mut stack = vec![start];
            let mut members = vec![];
            let mut incoming = false;
            while let Some(i) = stack.pop() {
                if component[i] != usize::MAX {
                    incoming |= component[i] != start;
                    continue;
                }
                component[i] = start;
                members.push(i);
                stack.extend(self.nodes[i].incoming.iter().filter(|&&j| eligible(i, j)));
            }
            let first = *members.iter().min().unwrap();
            let cycle = members.len() > 1 || self.nodes[first].out.contains(&first);
            if cycle {
                self.cycles.push(members);
            }
            if !incoming
                && matches!(
                    self.nodes[first].purpose,
                    Purpose::Production | Purpose::Tool
                )
            {
                roots.push((first, if cycle { "cycle" } else { "source" }));
            }
        }
        for (i, reason) in roots {
            self.nodes[i].root = Some(reason);
        }
    }

    pub(super) fn entrypoints(&self) -> Vec<String> {
        self.nodes
            .iter()
            .filter(|node| node.root.is_some() && node.root != Some("suite"))
            .map(|node| node.path.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub(super) fn suite(&self, root: &str) -> impl DoubleEndedIterator<Item = &str> {
        self.ids
            .get(root)
            .into_iter()
            .flat_map(|&i| &self.nodes[i].out)
            .map(|&i| self.nodes[i].path.as_str())
    }

    fn memberships(&self, uri: &str) -> Vec<usize> {
        let Some(&file) = self.ids.get(uri) else {
            return vec![];
        };
        if let Some((_, roots)) = self.recent.lock().unwrap().iter().find(|(f, _)| *f == file) {
            return roots.clone();
        }
        let leaf = &self.nodes[file];
        let mut roots: Vec<_> = self
            .walk(file, true)
            .into_iter()
            .filter(|&i| self.nodes[i].root.is_some())
            .collect();
        roots.sort_by_key(|&i| {
            let n = &self.nodes[i];
            (
                n.owner != leaf.owner,
                n.purpose != leaf.purpose,
                n.purpose != Purpose::Production,
                n.priority,
                i,
            )
        });
        let mut recent = self.recent.lock().unwrap();
        recent.push_front((file, roots.clone()));
        recent.truncate(64);
        roots
    }
}

impl AnalysisHost {
    pub(super) fn discovery_for(&self, project: &Project) -> Option<&Discovery> {
        if !project.discovers_library() {
            return None;
        }
        let slot = self.programs.discovery.get(&project.root)?;
        Some(slot.get_or_init(|| Box::new(self.discover(project))))
    }

    pub(super) fn program_roots(&self, uri: &str) -> Vec<String> {
        let Some(g) =
            Project::find(&self.programs.projects, uri).and_then(|p| self.discovery_for(p))
        else {
            return vec![];
        };
        g.memberships(uri)
            .into_iter()
            .map(|i| g.nodes[i].path.clone())
            .collect()
    }

    // A single safe declaration is insufficient if another compilation
    // can bind its callers differently. Explicit targets retain their rules.
    pub(super) fn certain_program(&self, uri: &str) -> bool {
        let Some(g) =
            Project::find(&self.programs.projects, uri).and_then(|p| self.discovery_for(p))
        else {
            return true;
        };
        let mut roots = g.memberships(uri);
        if roots.is_empty() {
            let Some(&id) = g.ids.get(uri) else {
                return false;
            };
            roots.push(id);
        }
        roots.into_iter().all(|root| {
            g.nodes[root].root != Some("cycle")
                && g.walk(root, false)
                    .iter()
                    .all(|&i| g.nodes[i].missing.is_empty() && !g.nodes[i].conditional)
        })
    }

    // Navigation may have several equally applicable production programs.
    // A test or tool consuming the library must not supply production members.
    pub(super) fn alternative_roots(&self, uri: &str) -> Vec<String> {
        let Some(g) =
            Project::find(&self.programs.projects, uri).and_then(|p| self.discovery_for(p))
        else {
            return vec![];
        };
        let Some(&file) = g.ids.get(uri) else {
            return vec![];
        };
        let leaf = &g.nodes[file];
        g.memberships(uri)
            .into_iter()
            .skip(1)
            .filter_map(|i| {
                let n = &g.nodes[i];
                (n.owner == leaf.owner && n.purpose == leaf.purpose).then(|| n.path.clone())
            })
            .collect()
    }

    fn discover(&self, project: &Project) -> Discovery {
        let mut g = Discovery::default();
        let mut suites: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        use crate::requires::Files;
        let paths: BTreeSet<_> = self
            .under(&project.root)
            .filter(|p| {
                p.ends_with(".cr")
                    && !self
                        .workspace
                        .stdlib_root
                        .as_ref()
                        .is_some_and(|sdk| p.starts_with(sdk))
            })
            .collect();
        for path in paths {
            let Some(index) = self.index(path) else {
                continue;
            };
            if index.skipped(Some(project)) {
                continue;
            }
            let owner = self.shard(path).into_owned();
            let key = self.shard_key(path);
            let rel = key.strip_prefix(&owner).unwrap_or(&key);
            let purpose = if path[project.root.len()..].starts_with("lib/")
                || rel.starts_with("lib/")
                || owner
                    .strip_prefix(self.shard_key(&project.root).as_ref())
                    .is_some_and(|suffix| suffix.contains("/lib/"))
                || Project::find(&self.programs.projects, path)
                    .is_none_or(|p| p.root != project.root)
            {
                Purpose::Dependency
            } else if rel.starts_with("spec/") || rel.starts_with("src/") && rel.contains("/spec/")
            {
                Purpose::Spec
            } else if matches!(
                rel.split('/').next(),
                Some(
                    "bench"
                        | "benchmarks"
                        | "examples"
                        | "samples"
                        | "tools"
                        | "scripts"
                        | "extras"
                        | "bin"
                )
            ) {
                Purpose::Tool
            } else {
                Purpose::Production
            };
            let i = g.insert(path.to_owned(), owner.clone(), purpose);
            if purpose == Purpose::Spec
                && rel.starts_with("spec/")
                && rel.ends_with("_spec.cr")
                && !rel.split('/').any(|s| s.starts_with('.'))
            {
                suites.entry(owner).or_default().push(i);
            }
        }
        for i in 0..g.nodes.len() {
            let path = g.nodes[i].path.clone();
            let idx = self.index(&path).unwrap();
            let selected = self.input_imports(&path, idx);
            g.nodes[i].conditional =
                selected.is_none() && idx.possible_imports(Some(project)) != Some(&[]);
            for name in selected
                .as_deref()
                .unwrap_or_else(|| idx.imports_for(Some(project)))
            {
                let paths = self.project_imports(&path, name, Some(project));
                if paths.is_empty() {
                    g.nodes[i].missing.push(name.clone());
                }
                for dest in paths {
                    if let Some(&j) = g.ids.get(&dest) {
                        g.link(i, j);
                    }
                }
            }
        }
        for (owner, specs) in suites {
            let suite = g.insert(format!("{owner}spec/"), owner, Purpose::Spec);
            g.nodes[suite].root = Some("suite");
            for spec in specs {
                g.link(suite, spec);
            }
        }
        g.roots();
        for (rank, path) in project
            .program()
            .entries
            .iter()
            .chain(&project.library)
            .enumerate()
        {
            if let Some(&i) = g.ids.get(path) {
                g.nodes[i].root = Some("anchor");
                g.nodes[i].priority = rank;
            }
        }
        g
    }

    #[doc(hidden)]
    pub fn program_report(&self) -> impl serde::Serialize {
        let Some(project) = self.programs.projects.first() else {
            return ProgramReport::default();
        };
        let g = self.discover(project);
        let relative = |s: &str| s.trim_start_matches(&project.root).to_owned();
        let names = |ids: &[usize]| {
            ids.iter()
                .map(|&i| relative(&g.nodes[i].path))
                .collect::<Vec<_>>()
        };
        let mut rows = BTreeMap::new();
        let mut cache = SearchGraphs::default();
        let mut raw = 0;
        for (i, n) in g.nodes.iter().enumerate() {
            let suite = n.root == Some("suite");
            raw +=
                usize::from(!suite && n.incoming.iter().all(|&j| g.nodes[j].root == Some("suite")));
            let files = if suite {
                vec![]
            } else {
                self.program_files(&n.path, false, &mut cache)
            };
            let roots = names(&g.memberships(&n.path));
            rows.insert(
                relative(&n.path),
                ProgramFile {
                    edges: names(&n.out),
                    incoming: names(&n.incoming),
                    missing: n.missing.clone(),
                    conditional: n.conditional,
                    current: files.first().map(|f| relative(f.0)),
                    size: files.len(),
                    root: n.root,
                    purpose: format!("{:?}", n.purpose),
                    closure: n.root.map(|_| g.walk(i, false).len() - usize::from(suite)),
                    preferred: roots.first().cloned(),
                    reason: roots
                        .first()
                        .map(|_| "own shard, purpose, production, anchor, path"),
                    memberships: roots,
                },
            );
        }
        ProgramReport {
            raw,
            cycles: g.cycles.iter().map(|c| names(c)).collect(),
            files: rows,
        }
    }
}

impl AnalysisHost {
    /// Expand another program of this file, or reuse it from the pool.
    pub(super) fn alternate<'a>(
        &'a self,
        uri: &str,
        root: &str,
        cache: &mut SearchGraphs<'a>,
    ) -> Option<std::sync::Arc<Expanded>> {
        if self.cancelled() {
            return None;
        }
        let project = Project::find(&self.programs.projects, uri);
        let key = (
            project.map_or_else(String::new, |p| p.root.clone()),
            root.to_owned(),
        );
        if let Some(program) = self.programs.pool.lock().unwrap().find(&key) {
            profile::expansion("hit", root);
            return Some(program);
        }
        // Borrow across expansion without holding a lock. A later
        // references request may reach more roots than navigation did.
        let mut snapshot = self
            .programs
            .graph_snapshot
            .lock()
            .unwrap()
            .take_if(|s| s.remaining > 0);
        profile::expansion("miss", root);
        let program =
            self.expand_alternate(uri, key, cache, snapshot.as_mut().map(|s| &mut s.cache));
        if let Some(mut pending) = snapshot {
            pending.remaining -= 1;
            *self.programs.graph_snapshot.lock().unwrap() = Some(pending);
        }
        let program = std::sync::Arc::new(program?);
        self.programs.pool.lock().unwrap().insert(
            program.clone(),
            &self.macros.live,
            &self.macros.sdk,
        );
        Some(program)
    }

    fn expand_alternate<'a>(
        &'a self,
        uri: &str,
        root: Root,
        cache: &mut SearchGraphs<'a>,
        mut snapshot: Option<&mut IndexCache>,
    ) -> Option<Expanded> {
        use crate::macros::{Inputs, Live};
        use std::hash::{DefaultHasher, Hash, Hasher};
        let target = self.target(uri);
        let (files, prelude) = self.program_and_prelude(uri, cache, Some(&root.1));
        let sdk_root = self.workspace.stdlib_root.as_deref();
        let mut sdk = self.macros.sdk.clone();
        let mut sdk_key = sdk_root.is_none().then_some(0);
        if let Some(prefix) = sdk_root
            && self.workspace.index_state != IndexState::Scanning
        {
            let sdk_files = Self::sdk_scope(prefix, files.clone(), prelude.clone());
            if snapshot.is_some() {
                let order = self.macro_order(uri, &sdk_files, None);
                sdk_key = self.graph_key(uri, &sdk_files, &order, None);
            }
            if !sdk.matches(&sdk_files, target) {
                let pooled = self
                    .programs
                    .pool
                    .lock()
                    .unwrap()
                    .sdk(|sdk| sdk.matches(&sdk_files, target));
                sdk = if let Some(shared) = pooled {
                    shared
                } else {
                    let raw: Scope = sdk_files
                        .iter()
                        .filter_map(|(path, _)| self.base_index(path))
                        .collect();
                    let order = self.macro_order(uri, &raw, None);
                    let (mut graph, _) = self.cached_expansion(
                        snapshot.as_deref_mut().zip(sdk_key),
                        &mut Live::default(),
                        &raw,
                        target,
                        None,
                        order,
                    )?;
                    if sdk_key.is_none() {
                        graph.share_with(&self.macros.sdk);
                    }
                    std::sync::Arc::new(graph)
                };
            }
        }
        let expanded: Scope = Self::with_prelude(files, prelude)
            .into_iter()
            .filter_map(|(path, _)| sdk.get(path).or_else(|| self.base_index(path)))
            .collect();
        let order = self.macro_order(uri, &expanded, sdk_root);
        // An expansion that needed no inputs is the one the active program
        // would produce. Keep any other under a key of its own.
        let key = snapshot
            .as_ref()
            .and_then(|_| self.graph_key(uri, &expanded, &order, Some(sdk_key?)));
        let partial = |graph: u64| {
            let mut hash = DefaultHasher::new();
            ("partial", &root.1, graph).hash(&mut hash);
            hash.finish()
        };
        let mut entry = snapshot.zip(key);
        if let Some((cache, key)) = &mut entry {
            for (key, complete) in [(*key, true), (partial(*key), false)] {
                if let Some(live) = Live::restore(cache, key, &expanded, target, &order) {
                    profile::expansion("restored", &root.1);
                    return Some(Expanded {
                        id: None,
                        root: Some(root),
                        live,
                        sdk,
                        used_host: false,
                        complete,
                    });
                }
            }
        }
        let withheld = Withheld::default();
        let inputs = Inputs {
            host: &withheld,
            root: &root.0,
            origin: uri,
        };
        let replay = self.programs.pool.lock().unwrap().take_replay(&root, &sdk);
        // Reused files may have requested inputs that the replay never asks
        // for again. Never promote a partial expansion to an active program.
        let complete = replay.as_ref().is_none_or(|p| p.complete);
        let mut previous = replay.map(|p| p.live).unwrap_or_default();
        let mut live = previous.try_recollect_cached(
            &expanded,
            target,
            Some(inputs),
            order,
            &|| self.cancelled(),
            entry.as_mut().map(|(cache, _)| &mut cache.fragments),
        )?;
        let complete = complete && !withheld.asked();
        if let Some((cache, key)) = entry {
            live.record(cache, if complete { key } else { partial(key) });
        } else {
            live.share_with(&self.macros.live);
        }
        Some(Expanded {
            id: None,
            root: Some(root),
            live,
            sdk,
            used_host: false,
            complete,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_batches_keep_workspace_roots_but_recheck_missing_imports_at_completion() {
        let mut s = AnalysisHost::default();
        s.setup(json!({"workspaceFolders":[{"uri":"file:///p"}]}));
        s.begin_indexing();
        let uri = "file:///p/main.cr";
        s.index_source(uri, Some("require \"extra\""), None);
        assert!(!s.certain_program(uri));
        s.index_stdlib(
            "file:///sdk/extra.cr",
            Some("class Extra; end"),
            Some("file:///sdk"),
        );
        assert!(s.programs.discovery["file:///p/"].get().is_some());
        s.finish_indexing(true);
        assert!(s.certain_program(uri));
    }

    #[test]
    fn discovery_is_lazy_and_import_edits_invalidate_only_containing_projects() {
        let mut s = AnalysisHost::default();
        s.setup(json!({"workspaceFolders":[
            {"uri":"file:///p"}, {"uri":"file:///p/sub"}, {"uri":"file:///q"}
        ]}));
        let main = "file:///p/sub/main.cr";
        let shared = "file:///p/sub/shared.cr";
        s.test_open(main, 1, "require \"./shared\"");
        s.index_source(shared, Some("class Shared; end"), None);
        s.index_source("file:///q/main.cr", Some("class Other; end"), None);
        let ready = |s: &AnalysisHost, root: &str| s.programs.discovery[root].get().is_some();
        assert_eq!(s.program_roots(shared), [main]);
        assert!(!ready(&s, "file:///p/"));
        assert!(!ready(&s, "file:///q/"));
        s.program_roots("file:///p/main.cr");
        s.program_roots("file:///q/main.cr");
        assert!(ready(&s, "file:///p/"));
        s.change_text(main, 2, "class Main; end");
        assert!(!ready(&s, "file:///p/"));
        assert!(!ready(&s, "file:///p/sub/"));
        assert!(ready(&s, "file:///q/"));
        assert_eq!(s.program_roots(shared), [shared]);
    }

    #[test]
    fn editing_a_body_keeps_the_topology_until_an_import_changes() {
        let mut s = AnalysisHost::default();
        s.setup(json!({"workspaceFolders":[{"uri":"file:///p"}]}));
        let uri = "file:///p/start.cr";
        s.test_open(uri, 1, "def one; 1; end");
        assert_eq!(s.program_roots(uri), [uri]);
        for (version, text, kept) in [
            (2, "def one; 2; end", true),
            (3, "require \"./next\"", false),
        ] {
            s.change_text(uri, version, text);
            assert_eq!(s.programs.discovery["file:///p/"].get().is_some(), kept);
        }
    }

    #[test]
    fn rebuilding_a_primary_macro_does_not_drop_an_independent_consumer() {
        let mut s = AnalysisHost::default();
        s.setup(json!({"workspaceFolders":[{"uri":"file:///p"}]}));
        let shared = "file:///p/shared.cr";
        let primary = "file:///p/a.cr";
        let body = |name: &str| {
            format!("require \"./shared\"\n{{% if true %}}class {name}; end{{% end %}}")
        };
        s.index_source(shared, Some("User.new"), None);
        s.index_source("file:///p/b.cr", Some(&body("User")), None);
        s.test_open(primary, 1, &body("User"));
        s.prepare_live(shared).unwrap();
        let root = "file:///p/b.cr";
        s.alternate(shared, root, &mut SearchGraphs::default())
            .unwrap();
        s.change_text(primary, 2, &body("Account"));
        s.prepare_live(shared).unwrap();
        assert!(
            s.macros
                .live
                .get(primary)
                .unwrap()
                .1
                .constants
                .contains_key("Account")
        );
        let programs: Vec<_> = s.programs.pool.get_mut().unwrap().iter().collect();
        assert_eq!(programs.len(), 1);
        assert!(
            programs[0]
                .live
                .get(root)
                .unwrap()
                .1
                .constants
                .contains_key("User")
        );
    }

    #[test]
    fn alternate_expansions_validate_edits_and_drop_removed_imports() {
        let mut s = AnalysisHost::default();
        s.setup(json!({"workspaceFolders":[{"uri":"file:///p"}]}));
        for root in ["a", "b"] {
            s.index_source(
                &format!("file:///p/{root}.cr"),
                Some(
                    "require \"./shared\"
class User; end",
                ),
                None,
            );
        }
        let uri = "file:///p/shared.cr";
        let source = "User.new";
        s.test_open(uri, 1, source);
        let query = |s: &mut AnalysisHost| match s.test_query(uri, 0, 1, Query::Definition) {
            Answer::Locations(items) => json!(items),
            _ => panic!(),
        };
        let expected = query(&mut s);
        assert_eq!(expected.as_array().unwrap().len(), 2);
        for (version, text) in [(2, "User.new\n# comment"), (3, source)] {
            s.change_text(uri, version, text);
            assert_eq!(s.programs.pool.get_mut().unwrap().len(), 1);
            assert_eq!(query(&mut s), expected);
        }
        s.index_source("file:///p/b.cr", Some("class User; end"), None);
        assert!(s.programs.pool.get_mut().unwrap().len() == 0);
        assert_eq!(query(&mut s).as_array().unwrap().len(), 1);
    }

    #[test]
    fn cycles_and_anchors_are_independent_of_index_order() {
        let inputs = [
            ("z.cr", "require \"./a\""),
            ("a.cr", "require \"./z\""),
            ("self.cr", "require \"./self\""),
            ("main.cr", "require \"./b\""),
            ("b.cr", "require \"./c\""),
            ("c.cr", "require \"./b\""),
            ("other.cr", "require \"./main\""),
            ("lib/pkg/src/pkg.cr", ""),
        ];
        for reverse in [false, true] {
            let mut s = AnalysisHost::default();
            s.setup(json!({"workspaceFolders":[{"uri":"file:///p"}]}));
            let mut files = inputs;
            if reverse {
                files.reverse();
            }
            for (name, text) in files {
                s.index_source(&format!("file:///p/{name}"), Some(text), None);
            }
            let report = json!(s.program_report());
            let rows = &report["files"];
            assert_eq!(report["cycles"].as_array().unwrap().len(), 3);
            assert_eq!(rows["z.cr"]["memberships"], json!(["a.cr"]));
            assert_eq!(rows["self.cr"]["root"], "cycle");
            assert_eq!(rows["b.cr"]["memberships"], json!(["main.cr", "other.cr"]));
            assert_eq!(rows["lib/pkg/src/pkg.cr"]["memberships"], json!([]));
        }
    }
}
