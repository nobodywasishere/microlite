//! Declaration positions grouped by interned path. Keep lexical path order
//! independent of which workspace file first introduced each name.
use crate::types::{Interner, PathId};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct PathMap {
    paths: Option<Interner>,
    rows: BTreeMap<PathId, Vec<usize>>,
}

impl PathMap {
    pub(super) fn push(&mut self, paths: &Interner, name: &str, pos: usize) {
        self.push_id(paths, paths.intern(name), pos);
    }

    pub(super) fn push_id(&mut self, paths: &Interner, id: PathId, pos: usize) {
        debug_assert!(self.paths.as_ref().is_none_or(|old| old.shared_with(paths)));
        self.paths.get_or_insert_with(|| paths.clone());
        self.rows.entry(id).or_default().push(pos);
    }

    pub fn get(&self, name: &str) -> Option<&[usize]> {
        let paths = self.paths.as_ref()?;
        // Most files contribute methods for just one owner.
        if self.rows.len() == 1 {
            let (&id, rows) = self.rows.first_key_value()?;
            return (paths.resolve(id) == name).then_some(rows);
        }
        self.rows.get(&paths.lookup(name)?).map(Vec::as_slice)
    }

    // Resolve once per run of indexes with the same table. An edited file
    // can come first, followed by hundreds of shared workspace indexes.
    pub(crate) fn lookup<'a>(name: impl AsRef<str>) -> impl FnMut(&'a Self) -> Option<&'a [usize]> {
        let mut cached = None;
        move |map| {
            if map.rows.len() <= 1 {
                return map.get(name.as_ref());
            }
            let paths = map.paths.as_ref()?;
            let id = match cached {
                Some((origin, id)) if paths.shared_with(origin) => id,
                _ => {
                    let id = paths.lookup(name.as_ref());
                    cached = Some((paths, id));
                    id
                }
            };
            map.rows.get(&id?).map(Vec::as_slice)
        }
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    // Building a hash index only needs paths in source-file order across files.
    pub(crate) fn unordered_keys(&self) -> impl Iterator<Item = &str> {
        self.rows
            .keys()
            .map(|&id| self.paths.as_ref().unwrap().resolve(id))
    }

    /// Lexical order for observable results. Use `unordered_keys` when
    /// building internal lookup tables to avoid allocating and sorting.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[usize])> {
        let mut items: Vec<_> = self
            .rows
            .iter()
            .map(|(id, ids)| (self.paths.as_ref().unwrap().resolve(*id), ids.as_slice()))
            .collect();
        items.sort_unstable_by_key(|&(path, _)| path);
        items.into_iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &[usize]> {
        self.iter().map(|(_, ids)| ids)
    }
}

impl std::ops::Index<&str> for PathMap {
    type Output = [usize];

    fn index(&self, name: &str) -> &Self::Output {
        self.get(name).expect("missing path")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_file_lookup_respects_interner_identity_for_hits_and_misses() {
        let shared = Interner::default();
        let foreign = Interner::default();
        let mut files: [PathMap; 5] = Default::default();
        files[1].push(&shared, "A", 1);
        files[2].push(&shared, "A", 2);
        files[2].push(&shared, "B", 3);
        files[3].push(&foreign, "C", 4);
        files[3].push(&foreign, "A", 5);
        files[4].push(&shared, "A", 6);
        files[4].push(&shared, "A", 7);
        files[4].push(&shared, "B", 8);
        for path in ["A", "B", "C", "Missing", ""] {
            let mut lookup = PathMap::lookup(path);
            for file in &files {
                assert_eq!(lookup(file), file.get(path));
            }
        }
        assert_eq!(shared.lookup("C"), None);
        assert_eq!(foreign.lookup("B"), None);
    }

    #[test]
    fn a_foreign_first_file_does_not_force_one_lookup_per_shared_file() {
        use std::cell::Cell;
        struct Probe<'a>(&'a Cell<usize>, &'a str);
        impl AsRef<str> for Probe<'_> {
            fn as_ref(&self) -> &str {
                self.0.set(self.0.get() + 1);
                self.1
            }
        }

        let shared = Interner::default();
        let edit = Interner::default();
        let mut first = PathMap::default();
        first.push(&edit, "Unrelated", 0);
        first.push(&edit, "Edited", 1);
        let mut disk = PathMap::default();
        disk.push(&shared, "Sibling", 2);
        disk.push(&shared, "Other", 3);
        for path in ["Edited", "Sibling", "Absent"] {
            let reads = Cell::new(0);
            let mut lookup = PathMap::lookup(Probe(&reads, path));
            assert_eq!(lookup(&first), first.get(path));
            for _ in 0..100 {
                assert_eq!(lookup(&disk), disk.get(path));
            }
            assert_eq!(reads.get(), 2, "{path}");
            assert_eq!(lookup(&first), first.get(path));
        }
    }

    #[test]
    fn lexical_keys_and_source_order_survive_reopenings_and_different_intern_order() {
        let paths = Interner::default();
        let mut map = PathMap::default();
        for (i, name) in ["Z", "A::C", "", "A", "Z", "A::C"].into_iter().enumerate() {
            map.push(&paths, name, i);
        }
        assert_eq!(map.keys().collect::<Vec<_>>(), ["", "A", "A::C", "Z"]);
        assert_eq!(map["A::C"], [1, 5]);
        assert_eq!(map["Z"], [0, 4]);
        assert!(map.get("Missing").is_none());
        assert_eq!(paths.lookup("Missing"), None);
        assert_eq!(
            map.clone().values().collect::<Vec<_>>(),
            [&[2][..], &[3], &[1, 5], &[0, 4]]
        );
    }
}
