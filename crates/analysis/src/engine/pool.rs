//! Expanded programs other than the active one. Switching files parks the
//! active program here, and navigation adds the other programs it visits.
//! Entries stay separate and are never merged into the editor's own graph.
use super::*;
use crate::macro_values::Value;
use crate::macros::{Live, MacroHost};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Workspace folder and discovered root.
pub(super) type Root = (String, String);

/// Names one expansion of a program. Inferred types carry it so they can
/// outlive a switch, but never the expansion they were read from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ProgramId(u64);

impl ProgramId {
    pub fn next(&mut self) -> Self {
        self.0 += 1;
        *self
    }
}

pub(super) struct Expanded {
    // None until a program has been active. Navigation from another file
    // doesn't cache any types for it.
    pub id: Option<ProgramId>,
    // None for a detached file or a template, which only match by their files.
    pub root: Option<Root>,
    pub live: Live,
    pub sdk: Arc<Live>,
    // An active program may have observed inputs unavailable to navigation.
    pub used_host: bool,
    // False if a macro asked for a host input that was withheld.
    pub complete: bool,
}

impl Expanded {
    fn refresh(&mut self, uri: &str, old: &Index, next: &Index, base: &Live) -> bool {
        if !self.live.refresh(uri, old, next) {
            // Retire the old type memos. A named program with a replay can
            // still reuse its SDK and untouched files on the next navigation.
            self.id = None;
            // Never combine a file expanded with real inputs and one
            // expanded with Withheld, even if the result stays partial.
            return !self.used_host && self.root.is_some() && self.live.pending_replay();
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
        let i = self
            .0
            .iter()
            .position(|p| p.root.as_ref() == Some(root) && !p.live.pending_replay())?;
        let program = self.0.remove(i)?;
        self.0.push_front(program.clone());
        Some(program)
    }

    /// Consume the unpublished graph only after selecting the SDK. A
    /// different SDK can change what even an untouched file expands to.
    pub fn take_replay(&mut self, root: &Root, sdk: &Arc<Live>) -> Option<Expanded> {
        let i = self.0.iter().position(|p| {
            p.root.as_ref() == Some(root) && p.live.pending_replay() && Arc::ptr_eq(&p.sdk, sdk)
        })?;
        Arc::into_inner(self.0.remove(i)?)
    }

    /// Take a program out to make it active. Only an expansion that never
    /// missed a host input can replace a fresh one.
    pub fn activate(&mut self, matches: impl Fn(&Expanded) -> bool) -> Option<Expanded> {
        let i = self
            .0
            .iter()
            .position(|p| p.complete && !p.live.pending_replay() && matches(p))?;
        Arc::into_inner(self.0.remove(i)?)
    }

    pub fn sdk(&self, matches: impl Fn(&Live) -> bool) -> Option<Arc<Live>> {
        self.0
            .iter()
            .find(|p| matches(&p.sdk))
            .map(|p| p.sdk.clone())
    }

    pub fn insert(&mut self, program: Arc<Expanded>, live: &Live, sdk: &Live) {
        // A complete expansion replaces a partial one of the same root.
        if program.root.is_some() {
            self.0.retain(|p| p.root != program.root);
        }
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
        // One program always fits, so two files can alternate at any size.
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

/// Secondary programs never start generators or watch files. Record whether
/// a macro wanted to, since the active program could then expand differently.
#[derive(Default)]
pub(super) struct Withheld(AtomicBool);

impl Withheld {
    pub fn asked(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn refuse<T>(&self) -> Option<T> {
        self.0.store(true, Ordering::Relaxed);
        None
    }
}

impl MacroHost for Withheld {
    fn inspect(&self, _: &str, _: &dyn Fn(&Document) -> Option<Value>) -> Option<Value> {
        self.refuse()
    }
    fn generator(&self, _: &str, _: &str, _: &str) -> Option<String> {
        self.refuse()
    }
    fn ecr(&self, _: &str) -> bool {
        self.0.store(true, Ordering::Relaxed);
        false
    }
    fn run(&self, _: &str, _: String, _: Vec<String>) -> Option<String> {
        self.refuse()
    }
    fn read(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Value> {
        self.refuse()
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
    fn switching_back_restores_the_expansion_and_its_types() {
        let mut s = workspace(&["1", "true"], "class Shared; end");
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
        let first = s.macros.program;
        let typed = s.memo.types.get(&root("1")).unwrap().at;
        assert_eq!(hover(&mut s, "true"), "answer : Bool");
        let second = s.macros.program;
        assert_ne!(first, second);
        // Types wait untouched while another program is active.
        assert_eq!(s.memo.types.get(&root("1")).unwrap().at, typed);
        for _ in 0..2 {
            assert_eq!(hover(&mut s, "1"), "answer : Int32");
            assert_eq!(s.macros.program, first);
            assert_eq!(hover(&mut s, "true"), "answer : Bool");
            assert_eq!(s.macros.program, second);
        }
        // Opening another saved file changes no program.
        s.test_open(SHARED, 1, "class Shared; end");
        assert_eq!(s.programs.pool.get_mut().unwrap().len(), 1);
        // A new declaration in a shared file can change every program.
        s.change_text(SHARED, 2, "class Shared; end\ndef made(n); n; end");
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
        assert!(s.memo.types.get(&root("true")).is_none());
    }

    #[test]
    fn navigation_and_editing_share_one_expansion_of_each_program() {
        let mut s = workspace(&["1", "true", "1.5", "nil"], "class Shared; end");
        s.test_open(SHARED, 1, "class Shared; end");
        s.test_query(SHARED, 0, 7, Query::Definition);
        assert_eq!(s.programs.pool.get_mut().unwrap().len(), 3);
        let of = |live: &Live, uri: &str| std::ptr::from_ref(live.get(uri).unwrap().1);
        let other = s.programs.pool.get_mut().unwrap().iter().next().unwrap();
        let uri = other.root.clone().unwrap().1;
        let expanded = of(&other.live, &uri);
        // Editing a file uses the expansion that navigation already made.
        s.test_query(&uri, 3, 2, Query::Hover);
        assert_eq!(of(&s.macros.live, &uri), expanded);
        assert_eq!(s.programs.pool.get_mut().unwrap().len(), 3);
        s.test_query(SHARED, 0, 7, Query::Definition);
        assert_eq!(s.programs.pool.get_mut().unwrap().len(), 3);
    }

    #[test]
    fn a_program_missing_host_inputs_never_becomes_active() {
        let read = "{% if read_file?(\"x\") %}class Extra; end{% end %}";
        for (shared, reusable) in [("class Shared; end", true), (read, false)] {
            let mut s = workspace(&["1", "true"], shared);
            hover(&mut s, "1");
            s.alternate(SHARED, &root("true"), &mut SearchGraphs::default())
                .unwrap();
            let pool = s.programs.pool.get_mut().unwrap();
            assert_eq!(pool.iter().next().unwrap().complete, reusable);
            assert_eq!(pool.activate(|_| true).is_some(), reusable);
        }
    }

    #[test]
    fn shifting_a_macro_definition_does_not_discard_unaffected_programs() {
        let source = "module Shared\n  private macro detect; 1; end\nend";
        let mut s = workspace(&["1", "true"], source);
        s.test_open(SHARED, 1, source);
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
        let first = s.macros.program;
        assert_eq!(hover(&mut s, "true"), "answer : Bool");
        s.change_text(SHARED, 2, &format!("# Docs\n{source}"));
        s.change_text(SHARED, 3, source);
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
        assert_eq!(s.macros.program, first);
    }

    #[test]
    fn a_parked_program_pending_replay_retires_its_types() {
        let source = "{% if true %}class Shared; end{% end %}";
        let mut s = workspace(&["1", "true"], source);
        s.test_open(SHARED, 1, source);
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
        assert_eq!(hover(&mut s, "true"), "answer : Bool");
        assert!(s.memo.types.get(&root("1")).is_some());

        s.change_text(SHARED, 2, &format!("\n{source}"));
        assert!(s.memo.types.get(&root("1")).is_none());
        let pool = s.programs.pool.get_mut().unwrap();
        let parked = pool.iter().next().unwrap();
        assert!(parked.live.pending_replay());
        assert!(parked.id.is_none());
        s.change_text(SHARED, 3, source);
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
    }

    #[test]
    fn active_replay_keeps_host_reads_through_a_program_switch() {
        let shared = r#"{% if file_exists?("src/shared.cr") %}class Extra; end{% end %}"#;
        let mut s = workspace(&["other"], shared);
        let uri = root("main");
        let source = "require \"./shared\"\n{% if true %}def old_name; end{% end %}";
        s.test_open(&uri, 1, source);
        s.prepare_live(&uri).unwrap();
        s.change_text(&uri, 2, &source.replace("old_name", "new_name"));
        assert!(s.macros.live.pending_replay());
        s.prepare_live(&uri).unwrap();
        s.prepare_live(&root("other")).unwrap();
        s.prepare_live(&uri).unwrap();
        let extra = |live: &Live| {
            live.get(SHARED)
                .is_some_and(|(_, index)| index.constants.contains_key("Extra"))
        };
        assert!(extra(&s.macros.live));

        // The same edit now needs a secondary expansion with no real inputs.
        s.prepare_live(&root("other")).unwrap();
        s.change_text(&uri, 3, source);
        let alternate = s
            .alternate(SHARED, &uri, &mut SearchGraphs::default())
            .unwrap();
        assert!(!alternate.complete);
        assert!(!extra(&alternate.live));
    }

    #[test]
    fn pending_alternates_replay_before_lookup_and_keep_withheld_inputs_partial() {
        let uri = root("main");
        let source = "require \"./shared\"\n{% if true %}def old_name; end{% end %}";
        let read = "{% if read_file?(\"x\") %}class Extra; end{% end %}";
        for (shared, complete) in [("class Shared; end", true), (read, false)] {
            let mut s = workspace(&[], shared);
            s.test_open(&uri, 1, source);
            let alternate = |s: &AnalysisHost| {
                s.alternate(SHARED, &uri, &mut SearchGraphs::default())
                    .unwrap()
            };
            let old = alternate(&s);
            let key = old.root.clone().unwrap();
            assert_eq!(old.complete, complete);
            drop(old);

            s.change_text(&uri, 2, &source.replace("old_name", "new_name"));
            let pool = s.programs.pool.get_mut().unwrap();
            let pending = pool.iter().next().unwrap();
            assert!(pending.live.pending_replay());
            assert!(pending.live.weight(&mut HashSet::new()) > 0);
            assert!(pool.find(&key).is_none());
            assert!(pool.activate(|_| true).is_none());

            let updated = alternate(&s);
            assert_eq!(updated.complete, complete);
            let index = updated.live.get(&uri).unwrap().1;
            assert!(index.declarations.iter().any(|d| d.name == "new_name"));
            assert!(!index.declarations.iter().any(|d| d.name == "old_name"));
        }
    }

    #[test]
    fn eviction_counts_shared_files_once_and_keeps_the_latest_program() {
        let mut s = workspace(
            &["1", "true", "1.5"],
            "{% if true %}class Shared; end{% end %}",
        );
        hover(&mut s, "1");
        hover(&mut s, "true");
        hover(&mut s, "1.5");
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
        let latest = programs[0].id;
        pool.trim(&empty, &empty, together);
        assert_eq!(pool.len(), 2);
        pool.trim(&empty, &empty, 0);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.iter().next().unwrap().id, latest);
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
    }

    #[test]
    fn cancelling_a_switch_keeps_the_program_being_left() {
        let mut s = workspace(&["1", "true"], "class Shared; end");
        hover(&mut s, "1");
        let first = s.macros.program;
        s.set_cancellation(Some(Box::new(|| true)));
        assert!(s.prepare_live(&root("true")).is_err());
        s.set_cancellation(None);
        assert_eq!(hover(&mut s, "1"), "answer : Int32");
        assert_eq!(s.macros.program, first);
    }
}
