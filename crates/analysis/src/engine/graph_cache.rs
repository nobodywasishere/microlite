//! One startup snapshot per workspace. The SDK and project have separate
//! keys so editing a project file can still reuse the expanded prelude.
use super::*;
use crate::macros::{Inputs, Live};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Other programs saved next to the active one for the next start.
pub(super) const SECONDARY: usize = 4;

// Bound the startup snapshot independently of live graph eviction or a
// change of primary program. An additional SDK can accompany each consumer.
pub(super) struct GraphSnapshot {
    pub(super) cache: IndexCache,
    pub(super) remaining: usize,
}

impl AnalysisHost {
    pub fn load_graph_cache(&mut self, bytes: &[u8]) {
        self.programs.graph_cache = Some(IndexCache::load(bytes));
    }

    pub fn take_graph_cache(&mut self) -> Option<Vec<u8>> {
        self.save_graph_cache(IndexCache::encode)
    }

    pub fn save_graph_cache<T>(
        &mut self,
        save: impl FnOnce(&IndexCache) -> Option<T>,
    ) -> Option<T> {
        let snapshot = self.programs.graph_snapshot.get_mut().unwrap();
        let pending = snapshot.as_mut()?;
        let bytes = pending.cache.checkpoint_with(save);
        if pending.remaining == 0 {
            snapshot.take();
        }
        bytes
    }

    pub(super) fn graph_key(
        &self,
        uri: &str,
        files: &Scope<'_>,
        order: &[usize],
        sdk: Option<u64>,
    ) -> Option<u64> {
        let mut hash = DefaultHasher::new();
        "live".hash(&mut hash);
        sdk.hash(&mut hash);
        self.target(uri).hash(&mut hash);
        Project::target_key(&self.programs.projects, &self.programs.default_target).hash(&mut hash);
        self.workspace.stdlib_root.hash(&mut hash);
        if sdk.is_some() {
            Project::find(&self.programs.projects, uri)
                .map(|p| &p.root)
                .hash(&mut hash);
        }
        order.hash(&mut hash);
        for &(path, _) in files {
            if self.expanded_index(path).is_some()
                || self
                    .workspace
                    .open
                    .get(path)
                    .is_some_and(|open| !self.workspace.matches_disk(path, &open.doc))
            {
                return None;
            }
            path.hash(&mut hash);
            self.workspace.disk.get(path)?.source_key?.hash(&mut hash);
        }
        Some(hash.finish())
    }

    pub(super) fn cached_expansion(
        &self,
        mut entry: Option<(&mut IndexCache, u64)>,
        previous: &mut Live,
        files: &Scope<'_>,
        target: &crate::target::Target,
        inputs: Option<Inputs<'_>>,
        order: Vec<usize>,
    ) -> Option<(Live, bool)> {
        if let Some((cache, key)) = &mut entry
            && let Some(graph) = Live::restore(cache, *key, files, target, &order)
        {
            profile::expansion("restored", files.first().map_or("", |f| f.0));
            return Some((graph, false));
        }
        // Reused files can still depend on earlier host reads. SDK
        // collections have no host and never touch the project trace.
        if inputs.is_some() {
            self.macros.inputs.lock().unwrap().accessed =
                previous.pending_replay() && self.macros.used_host;
        }
        let mut graph = previous.try_recollect_cached(
            files,
            target,
            inputs,
            order,
            &|| self.cancelled(),
            entry.as_mut().map(|(cache, _)| &mut cache.fragments),
        )?;
        let used_host = inputs.is_some() && self.macros.inputs.lock().unwrap().accessed;
        if !used_host && let Some((cache, key)) = entry {
            graph.record(cache, key);
        }
        Some((graph, used_host))
    }
}
