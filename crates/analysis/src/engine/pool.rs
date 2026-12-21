//! Expanded programs other than the active one, which navigation visits.
//! Entries stay separate and are never merged into the editor's own graph.
use super::*;
use crate::macros::Live;
use std::sync::Arc;

/// Workspace folder and discovered root.
pub(super) type Root = (String, String);

pub(super) struct Expanded {
    pub root: Root,
    pub live: Live,
    pub sdk: Arc<Live>,
}

impl Expanded {
    fn refresh(&mut self, uri: &str, old: &Index, next: &Index, base: &Live) -> bool {
        if !self.live.refresh(uri, old, next) {
            return false;
        }
        self.live.share_file(uri, base);
        true
    }

    pub fn scope<'a>(&'a self, host: &'a AnalysisHost) -> Scope<'a> {
        self.live
            .paths()
            .filter_map(|uri| {
                self.live
                    .get(uri)
                    .or_else(|| self.sdk.get(uri))
                    .or_else(|| host.base_index(uri))
            })
            .collect()
    }
}

/// Most recently used first.
#[derive(Default)]
pub(super) struct Pool(VecDeque<Arc<Expanded>>);

impl Pool {
    /// Approximate bytes kept beyond the active program. Expansions share
    /// unchanged files, so related programs cost much less than the first.
    pub const BYTES: usize = 32 * 1024 * 1024;
    /// A folder of standalone scripts has a tiny program per file. They
    /// rebuild in a few milliseconds, so don't fill the budget with them.
    pub const PROGRAMS: usize = 32;

    pub fn find(&mut self, root: &Root) -> Option<Arc<Expanded>> {
        let i = self.0.iter().position(|p| p.root == *root)?;
        let program = self.0.remove(i)?;
        self.0.push_front(program.clone());
        Some(program)
    }

    pub fn sdk(&self, matches: impl Fn(&Live) -> bool) -> Option<Arc<Live>> {
        self.0
            .iter()
            .find(|p| matches(&p.sdk))
            .map(|p| p.sdk.clone())
    }

    pub fn insert(&mut self, program: Arc<Expanded>, live: &Live, sdk: &Live) {
        self.0.retain(|p| p.root != program.root);
        self.0.push_front(program);
        self.trim(live, sdk, Self::BYTES);
    }

    pub fn trim(&mut self, live: &Live, sdk: &Live, bytes: usize) {
        let mut seen = HashSet::new();
        live.weight(&mut seen);
        sdk.weight(&mut seen);
        let mut used = 0;
        let keep = self
            .0
            .iter()
            .take(Self::PROGRAMS)
            .take_while(|p| {
                used += p.live.weight(&mut seen) + p.sdk.weight(&mut seen);
                used <= bytes
            })
            .count();
        // One program always fits, so repeating a search can reuse it.
        self.0.truncate(keep.max(1));
    }

    pub fn refresh(&mut self, uri: &str, old: &Index, next: &Index, live: &Live) {
        self.0.retain_mut(|program| {
            Arc::get_mut(program).is_some_and(|p| p.refresh(uri, old, next, live))
        });
    }

    pub fn iter(&self) -> impl Iterator<Item = &Expanded> {
        self.0.iter().map(Arc::as_ref)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHARED: &str = "file:///p/src/shared.cr";

    fn root(name: &str) -> String {
        format!("file:///p/src/{name}.cr")
    }

    fn workspace(names: &[&str], shared: &str) -> AnalysisHost {
        let mut s = AnalysisHost::default();
        s.setup(json!({"workspaceFolders":[{"uri":"file:///p"}]}));
        s.index_source(SHARED, Some(shared), None);
        for name in names {
            let text = format!(
                "require \"./shared\"\nmacro emit; def made; {name}; end; end; emit\nanswer = made\nanswer"
            );
            s.index_source(&root(name), Some(&text), None);
            s.test_open(&root(name), 1, &text);
        }
        s
    }

    fn hover(s: &mut AnalysisHost, name: &str) -> String {
        let Answer::Hover(item) = s.test_query(&root(name), 3, 2, Query::Hover) else {
            panic!()
        };
        item.unwrap().content
    }

    #[test]
    fn eviction_counts_shared_files_once_and_keeps_the_latest_program() {
        let mut s = workspace(
            &["1", "true", "1.5"],
            "{% if true %}class Shared; end{% end %}",
        );
        hover(&mut s, "1");
        for name in ["true", "1.5"] {
            s.alternate(SHARED, &root(name), &mut SearchGraphs::default())
                .unwrap();
        }
        let empty = Live::default();
        let pool = s.programs.pool.get_mut().unwrap();
        assert_eq!(pool.len(), 2);
        let programs: Vec<_> = pool.iter().collect();
        let alone: usize = programs
            .iter()
            .map(|p| p.live.weight(&mut HashSet::new()))
            .sum();
        let mut seen = HashSet::new();
        let together: usize = programs.iter().map(|p| p.live.weight(&mut seen)).sum();
        assert!(together < alone, "{together} < {alone}");
        let latest = programs[0].root.clone();
        pool.trim(&empty, &empty, together);
        assert_eq!(pool.len(), 2);
        pool.trim(&empty, &empty, 0);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.iter().next().unwrap().root, latest);
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
    }
}
