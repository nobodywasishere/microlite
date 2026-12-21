//! Source-keyed SDK declaration indexes. The host still discovers and reads
//! files, so removed files disappear and modified files miss independently.
use super::{Document, Index, Interner};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hasher},
};

// Bump for incompatible indexing changes within the same release.
const VERSION: &[u8] = concat!("microlite-sdk-1/", env!("CARGO_PKG_VERSION"), "\0").as_bytes();

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

#[derive(Default)]
pub struct SdkCache {
    previous: BTreeMap<u64, Vec<u8>>,
    current: BTreeMap<u64, Vec<u8>>,
    changed: bool,
}

impl SdkCache {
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

    // Drop entries for files the current scan didn't encounter. Avoid
    // rewriting the cache when the SDK has not changed.
    pub fn finish(self) -> Option<Vec<u8>> {
        if self.current.is_empty() || (!self.changed && self.previous.is_empty()) {
            return None;
        }
        let entries: BTreeMap<_, _> = self
            .current
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();
        let data = postcard::to_allocvec(&entries).ok()?;
        Some([VERSION, &fingerprint(&data).to_le_bytes(), &data].concat())
    }

    pub fn restore(&mut self, text: &str, paths: &Interner) -> Option<Index> {
        let key = fingerprint(text.as_bytes());
        if let Some(data) = self.previous.remove(&key) {
            self.current.insert(key, data);
        }
        let data = self.current.get(&key)?;
        let mut index: Index = paths.with_cache_paths(|| postcard::from_bytes(data)).ok()?;
        // Rebuild lookup maps and give each forall a fresh lexical scope.
        for declaration in std::mem::take(&mut index.declarations) {
            index.push(declaration);
        }
        Some(index)
    }

    pub fn record(&mut self, doc: &Document, index: &Index) {
        // Project::collect evaluates top-level conditional imports and
        // skip_file against the active targets. Never freeze those choices.
        let root = doc.tree.root_node();
        if doc.text.contains("skip_file")
            || (doc.text.contains("require")
                && root
                    .named_children(&mut root.walk())
                    .any(|n| matches!(n.kind(), "macro_if" | "macro_unless")))
        {
            return;
        }
        if let Ok(data) = index
            .paths
            .with_cache_paths(|| postcard::to_allocvec(index))
        {
            self.current.insert(fingerprint(doc.text.as_bytes()), data);
            self.changed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observable::Changes;

    fn snapshot(sources: &[&str]) -> Vec<u8> {
        let mut cache = SdkCache::default();
        let mut parser = crate::parser();
        for text in sources {
            let doc = Document::new(&mut parser, text.to_string(), 0);
            cache.record(&doc, &Index::collect(&doc));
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
        let mut cache = SdkCache::load(&snapshot(&[text]));
        let paths = Interner::default();
        paths.typed("Unrelated");
        let restored = cache.restore(text, &paths).unwrap();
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
        let mut cache = SdkCache::load(&snapshot(&[keep, removed, guarded, skipped]));
        let paths = Interner::default();
        for source in ["class C; end", guarded, skipped] {
            assert!(cache.restore(source, &paths).is_none());
        }
        assert!(cache.restore(keep, &paths).is_some());
        let mut next = SdkCache::load(&cache.finish().unwrap());
        assert!(next.restore(removed, &paths).is_none());
        assert!(next.restore(keep, &paths).is_some());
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
                    SdkCache::load(bytes)
                        .restore(text, &Interner::default())
                        .is_none()
                );
            }
        }
    }
}
