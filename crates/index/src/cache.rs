//! Source-keyed declarations and optional reference offsets. The host still
//! reads every file, so edits and deletions affect only their own entries.
use super::{Document, Index, Interner};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Seek, SeekFrom, Write},
    sync::{Arc, Weak},
};

const VERSION: &[u8] = concat!(
    "microlite/",
    env!("CARGO_PKG_VERSION"),
    "/",
    env!("MICROLITE_CACHE_ID"),
    "\0"
)
.as_bytes();

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

#[derive(Default)]
pub struct IndexCache {
    pub fragments: Fragments,
    previous: BTreeMap<u64, Vec<u8>>,
    current: BTreeMap<u64, Vec<u8>>,
    // Reuse postcard's growing buffer across files. Only the exact
    // serialized lengths need to stay live until the scan is published.
    scratch: Vec<u8>,
    changed: bool,
    checkpointed: bool,
    // Only used for graph snapshots. A snapshot must not pin evicted programs.
    overlays: BTreeMap<u64, Weak<Index>>,
}

// Keep only syntax from large generated fragments during startup. Alternate
// programs still render independently and apply their own source maps.
#[derive(Default)]
pub struct Fragments {
    bytes: usize,
    entries: BTreeMap<Box<str>, (String, Box<[u8]>)>,
}

impl Fragments {
    pub fn get(&self, paths: &Interner, source: &str, owner: &str) -> Option<Index> {
        let (saved, data) = self.entries.get(source)?;
        if saved != owner {
            return None;
        }
        let mut index: Index = paths.with_cache_paths(|| postcard::from_bytes(data).ok())?;
        index.restore_lookups();
        Some(index)
    }

    pub fn save(&mut self, source: String, owner: &str, index: &Index) {
        const LIMIT: usize = 2 * 1024 * 1024;
        let size = self.bytes + source.len() + owner.len();
        if size <= LIMIT
            && !self.entries.contains_key(source.as_str())
            && let Some(data) = index.cache_bytes()
            && size + data.len() <= LIMIT
        {
            self.bytes = size + data.len();
            self.entries.insert(
                source.into_boxed_str(),
                (owner.into(), data.into_boxed_slice()),
            );
        }
    }
}

impl IndexCache {
    pub fn load(bytes: &[u8]) -> Self {
        Self::decode(bytes).unwrap_or_default()
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let (checksum, data) = bytes.strip_prefix(VERSION)?.split_at_checked(8)?;
        if fingerprint(data).to_le_bytes() != checksum {
            return None;
        }
        let entries: BTreeMap<u64, &[u8]> = postcard::from_bytes(data).ok()?;
        Some(Self {
            previous: entries
                .into_iter()
                .map(|(key, data)| (key, data.to_vec()))
                .collect(),
            ..Self::default()
        })
    }

    // Graph construction spans several requests. Keep validated entries and
    // weak overlay references available for the next consumer, but publish
    // only when a newly recorded graph has changed the snapshot.
    pub fn checkpoint(&mut self) -> Option<Vec<u8>> {
        self.checkpoint_with(Self::encode)
    }

    pub fn checkpoint_with<T>(&mut self, save: impl FnOnce(&Self) -> Option<T>) -> Option<T> {
        self.fragments = Fragments::default();
        if !self.changed {
            return None;
        }
        let bytes = save(self)?;
        self.changed = false;
        self.checkpointed = true;
        Some(bytes)
    }

    // Drop entries for files the current scan didn't encounter. Avoid
    // rewriting the cache when the scan found the same sources.
    pub fn finish(self) -> Option<Vec<u8>> {
        self.into_changed()?.encode()
    }

    pub fn into_changed(self) -> Option<Self> {
        (self.changed || !self.previous.is_empty()).then_some(self)
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let capacity =
            VERSION.len() + 18 + self.current.values().map(|v| v.len() + 20).sum::<usize>();
        let mut cursor = io::Cursor::new(Vec::with_capacity(capacity));
        self.write_to(&mut cursor).ok()?;
        Some(cursor.into_inner())
    }

    // Postcard encodes a map as a count and successive key/value pairs.
    // Stream each byte string directly, then fill in the payload checksum.
    pub fn write_to(&self, out: &mut (impl Write + Seek)) -> io::Result<()> {
        out.write_all(VERSION)?;
        out.write_all(&[0; 8])?;
        let mut hash = DefaultHasher::new();
        let mut emit = |bytes: &[u8]| {
            hash.write(bytes);
            out.write_all(bytes)
        };
        // Two u64 varints occupy at most twenty bytes.
        let mut buf = [0; 20];
        emit(postcard::to_slice(&self.current.len(), &mut buf).map_err(io::Error::other)?)?;
        for (key, data) in &self.current {
            emit(postcard::to_slice(&(key, data.len()), &mut buf).map_err(io::Error::other)?)?;
            emit(data)?;
        }
        out.seek(SeekFrom::Start(VERSION.len() as u64))?;
        out.write_all(&hash.finish().to_le_bytes())
    }

    pub fn contains(&self, key: u64) -> bool {
        self.previous.contains_key(&key) || self.current.contains_key(&key)
    }

    pub fn restore<T: serde::de::DeserializeOwned>(
        &mut self,
        key: u64,
        paths: &Interner,
    ) -> Option<(Index, T)> {
        let (mut index, extra): (Index, T) = paths.with_cache_paths(|| self.read(key))?;
        index.restore_lookups();
        Some((index, extra))
    }

    pub fn read<T: serde::de::DeserializeOwned>(&mut self, key: u64) -> Option<T> {
        if let Some(data) = self.previous.remove(&key) {
            // A checkpoint omitted unread entries. If a later request can
            // still use one, include it again in the next published graph.
            self.changed |= self.checkpointed;
            self.current.insert(key, data);
        }
        let data = self.current.get(&key)?;
        postcard::from_bytes(data).ok()
    }

    // Graph records use even keys. Their separately stored file indexes use
    // odd keys and can be referenced by several independently validated graphs.
    pub fn record_overlay(&mut self, uri: &str, index: &mut Arc<Index>) -> Option<u64> {
        let mut bytes = index.cache_bytes()?;
        let mut hash = DefaultHasher::new();
        uri.hash(&mut hash);
        hash.write(&bytes);
        let key = hash.finish() | 1;
        if let Some(old) = self.previous.get(&key).or_else(|| self.current.get(&key)) {
            // A collision must never alias two different expansion results.
            if old != &bytes {
                return None;
            }
            if let Some(shared) = self.overlays.get(&key).and_then(Weak::upgrade) {
                *index = shared;
                return Some(key);
            }
            self.previous.remove(&key);
        }
        // Expansion is complete. Long-lived shared overlays and their
        // serialized snapshots no longer need spare growth capacity.
        if let Some(index) = Arc::get_mut(index) {
            index.declarations.shrink_to_fit();
        }
        bytes.shrink_to_fit();
        self.current.insert(key, bytes);
        self.overlays.insert(key, Arc::downgrade(index));
        Some(key)
    }

    pub fn restore_overlay(&mut self, key: u64) -> Option<Arc<Index>> {
        if key & 1 == 0 {
            return None;
        }
        if let Some(shared) = self.overlays.get(&key).and_then(Weak::upgrade) {
            return Some(shared);
        }
        let mut index: Index = Interner::default().with_cache_paths(|| self.read(key))?;
        index.restore_lookups();
        let index = Arc::new(index);
        self.overlays.insert(key, Arc::downgrade(&index));
        Some(index)
    }

    pub fn sdk_key(text: &str) -> u64 {
        fingerprint(text.as_bytes())
    }

    pub fn target_independent(doc: &Document) -> bool {
        // Project::collect evaluates top-level conditional imports and
        // skip_file against the active targets. These need a scoped key.
        let root = doc.tree.root_node();
        !(doc.text.contains("skip_file")
            || (doc.text.contains("require")
                && root
                    .named_children(&mut root.walk())
                    .any(|n| matches!(n.kind(), "macro_if" | "macro_unless"))))
    }

    pub fn record(&mut self, key: u64, index: &Index, extra: &impl serde::Serialize) {
        index
            .paths
            .with_cache_paths(|| self.write(key, &(index, extra)));
    }

    pub fn write(&mut self, key: u64, value: &impl serde::Serialize) {
        self.scratch.clear();
        if let Ok(data) = postcard::to_extend(value, std::mem::take(&mut self.scratch)) {
            self.current.insert(key, data.clone());
            self.scratch = data;
            self.changed = true;
        }
    }
}

impl Index {
    pub fn cache_bytes(&self) -> Option<Vec<u8>> {
        self.paths
            .with_cache_paths(|| postcard::to_allocvec(self).ok())
    }

    /// Whether anything recorded here contains this text. Method bodies are
    /// not recorded, only what was learned from them.
    pub fn mentions(&self, text: &str) -> bool {
        self.cache_bytes().is_none_or(|bytes| {
            bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        })
    }

    pub fn restore_lookups(&mut self) {
        // Rebuild lookup maps and give each forall a fresh lexical scope.
        let declarations = std::mem::take(&mut self.declarations);
        self.declarations.reserve_exact(declarations.len());
        for declaration in declarations {
            self.push(declaration);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observable::Changes;

    #[test]
    fn a_late_cache_hit_survives_an_earlier_checkpoint() {
        let mut saved = IndexCache::default();
        saved.write(2, &42u8);
        saved.write(4, &43u8);
        let mut cache = IndexCache::load(&saved.finish().unwrap());
        assert_eq!(cache.read::<u8>(2), Some(42));
        assert!(cache.checkpoint().is_none());
        cache.write(6, &44u8);
        let partial = cache.checkpoint().unwrap();
        assert!(!IndexCache::load(&partial).contains(4));
        assert_eq!(cache.read::<u8>(4), Some(43));
        let full = IndexCache::load(&cache.checkpoint().unwrap());
        assert!([2, 4, 6].into_iter().all(|k| full.contains(k)));
        assert!(cache.checkpoint().is_none());
    }

    #[test]
    fn single_buffer_matches_previous_snapshot_format() {
        let mut cache = IndexCache::default();
        cache.write(u64::MAX, &vec![42u8; 256]);
        cache.write(0, &());
        let entries: BTreeMap<_, _> = cache
            .current
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();
        let data = postcard::to_allocvec(&entries).unwrap();
        let expected = [VERSION, &fingerprint(&data).to_le_bytes(), &data].concat();
        assert_eq!(cache.finish().unwrap(), expected);
    }

    fn snapshot(sources: &[&str]) -> Vec<u8> {
        let mut cache = IndexCache::default();
        let mut parser = crate::parser();
        for text in sources {
            let doc = Document::new(&mut parser, text.to_string(), 0);
            if IndexCache::target_independent(&doc) {
                cache.record(IndexCache::sdk_key(text), &Index::collect(&doc), &());
            }
        }
        cache.finish().unwrap()
    }

    #[test]
    fn restores_lookup_tables_and_lexical_types_in_a_different_arena() {
        let text = r#"require "./other"
class Box < Parent
  include Helpers
  # Copy a value.
  def copy(x : T) : T forall T; x; end
  def map(&); yield copy(1); end
end"#;
        let mut cache = IndexCache::load(&snapshot(&[text]));
        let paths = Interner::default();
        paths.typed("Unrelated");
        let (restored, ()) = cache
            .restore::<()>(IndexCache::sdk_key(text), &paths)
            .unwrap();
        let fresh = Index::collect(&Document::new(&mut crate::parser(), text.into(), 0));
        assert_eq!(fresh.observable_changes(&restored), Changes::None);
        assert!(restored.constants.contains_key("Box"));
        let method = &restored.declarations[restored.methods.get("Box").unwrap()[0]];
        assert_eq!(method.documentation.as_deref(), Some("Copy a value."));
        assert!(method.parameters[0].ty.as_ref().unwrap().is_parameter());
        assert!(!paths.typed("T").is_parameter());
        assert!(cache.finish().is_none());
    }

    #[test]
    fn changed_deleted_and_target_dependent_sources_do_not_survive() {
        let keep = "class A; end";
        let removed = "class B; end";
        let guarded = "{% if flag?(:win32) %}require \"./windows\"{% end %}";
        let skipped = "{% skip_file if flag?(:win32) %}";
        let mut cache = IndexCache::load(&snapshot(&[keep, removed, guarded, skipped]));
        let paths = Interner::default();
        for source in ["class C; end", guarded, skipped] {
            assert!(
                cache
                    .restore::<()>(IndexCache::sdk_key(source), &paths)
                    .is_none()
            );
        }
        assert!(
            cache
                .restore::<()>(IndexCache::sdk_key(keep), &paths)
                .is_some()
        );
        let mut next = IndexCache::load(&cache.finish().unwrap());
        assert!(
            next.restore::<()>(IndexCache::sdk_key(removed), &paths)
                .is_none()
        );
        assert!(
            next.restore::<()>(IndexCache::sdk_key(keep), &paths)
                .is_some()
        );
    }

    #[test]
    fn removing_the_last_file_drops_its_saved_declarations() {
        let old = snapshot(&["class Removed; end"]);
        let empty = IndexCache::load(&old).finish().unwrap();
        let cache = IndexCache::load(&empty);
        assert!(cache.previous.is_empty());
        assert!(cache.finish().is_none());
    }

    #[test]
    fn incompatible_truncated_and_corrupt_snapshots_are_misses() {
        let text = "module M; end";
        let data = snapshot(&[text]);
        for i in [0, VERSION.len(), data.len() - 1] {
            let mut damaged = data.clone();
            damaged[i] ^= 1;
            for bytes in [&damaged[..], &data[..i]] {
                assert!(
                    IndexCache::load(bytes)
                        .restore::<()>(IndexCache::sdk_key(text), &Interner::default())
                        .is_none()
                );
            }
        }
    }
}
