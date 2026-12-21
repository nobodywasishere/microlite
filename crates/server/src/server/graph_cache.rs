//! One startup snapshot per workspace. The SDK and project have separate
//! keys so editing a project file can still reuse the expanded prelude.
use super::*;
use crate::macros::{Inputs, Live};
use std::hash::{DefaultHasher, Hash, Hasher};

impl Server {
    pub fn load_graph_cache(&mut self, bytes: &[u8]) {
        self.graph_cache = Some(IndexCache::load(bytes));
    }

    pub fn take_graph_cache(&mut self) -> Option<Vec<u8>> {
        let snapshot = self.graph_snapshot.get_mut().unwrap();
        let cache = snapshot.as_ref()?;
        // A hover or diagnostic only reads the preferred program. A warm
        // startup should neither erase the other programs on disk nor force
        // the first navigation to rebuild them. Retire remaining bytes once
        // navigation has had a chance to reuse them.
        if !cache.has_writes() {
            if !cache.has_unread() || !self.alternates.get_mut().unwrap().is_empty() {
                snapshot.take();
            }
            return None;
        }
        snapshot.take()?.finish()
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
        Project::target_key(&self.projects, &self.default_target).hash(&mut hash);
        self.stdlib_root.hash(&mut hash);
        if sdk.is_some() {
            Project::find(&self.projects, uri)
                .map(|p| &p.root)
                .hash(&mut hash);
        }
        order.hash(&mut hash);
        for &(path, _) in files {
            if self.expanded_index(path).is_some()
                || self
                    .open
                    .get(path)
                    .is_some_and(|open| !self.matches_disk(path, &open.doc))
            {
                return None;
            }
            path.hash(&mut hash);
            self.disk.get(path)?.source_key?.hash(&mut hash);
        }
        Some(hash.finish())
    }

    pub(super) fn cached_expansion(
        &self,
        entry: Option<(&mut IndexCache, u64)>,
        previous: &mut Live,
        files: &Scope<'_>,
        target: &crate::target::Target,
        inputs: Option<Inputs<'_>>,
        order: Vec<usize>,
    ) -> Option<Live> {
        let Some((cache, key)) = entry else {
            return previous.try_recollect_with(files, target, inputs, order, &|| self.cancelled());
        };
        if let Some(graph) = Live::restore(cache, key, files, target, &order) {
            profile::expansion("restored", files.first().map_or("", |f| f.0));
            return Some(graph);
        }
        self.inputs.lock().unwrap().accessed = false;
        let mut graph =
            previous.try_recollect_with(files, target, inputs, order, &|| self.cancelled())?;
        if !self.inputs.lock().unwrap().accessed {
            graph.record(cache, key);
        }
        Some(graph)
    }
}
