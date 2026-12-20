//! Append-only names shared by indexes in the same generation.
use super::arena::TyId;
use std::{
    borrow::Borrow,
    collections::HashMap,
    hash::Hash,
    sync::{Arc, OnceLock, RwLock},
};

/// Identity of a spelling within one table. A leading `::` bypasses
/// lexical scopes, so only name resolution may remove it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathId(u32);

#[derive(Clone, Default)]
pub struct Interner(Arc<Tables>);

#[derive(Default)]
struct Tables {
    paths: Table<str, OnceLock<TyId>>,
    next_scope: std::sync::atomic::AtomicU32,
    // Some files only contribute declarations. Allocate the type table
    // on the first semantic query or typed restriction.
    types: OnceLock<Box<Table<super::arena::Ty>>>,
}

impl Interner {
    // Binder IDs are local to this arena, just like type IDs. Source offsets
    // cannot identify a declaration across files or generated fragments.
    pub fn next_scope(&self) -> Option<u32> {
        use std::sync::atomic::Ordering::Relaxed;
        let counter = &self.0.next_scope;
        let mut scope = counter.load(Relaxed);
        while let Err(current) =
            counter.compare_exchange_weak(scope, scope.checked_add(1)?, Relaxed, Relaxed)
        {
            scope = current;
        }
        Some(scope)
    }

    pub(super) fn nodes(&self) -> &Table<super::arena::Ty> {
        self.0.types.get_or_init(Default::default)
    }
}

// Page k holds IDs [2^k, 2^(k+1)). Pages never move, so a reader can
// borrow a value while an expansion interns more entries on another thread.
// A spelling also caches its unbound type. Structural nodes use () here,
// so their pages have no metadata overhead.
type Page<T, M> = Box<[(OnceLock<Arc<T>>, M)]>;
pub(super) struct Table<T: ?Sized + 'static, M = ()> {
    names: RwLock<HashMap<Arc<T>, u32>>,
    pages: [OnceLock<Page<T, M>>; u32::BITS as usize],
    limit: u32,
}

#[cfg(feature = "trace-types")]
impl<T: ?Sized, M> Drop for Table<T, M> {
    fn drop(&mut self) {
        let count = self
            .names
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        crate::type_trace::table_entries::<T>()
            .fetch_sub(count, std::sync::atomic::Ordering::Relaxed);
    }
}

impl<T: ?Sized, M> Default for Table<T, M> {
    fn default() -> Self {
        Self::with_limit(u32::MAX - 1)
    }
}

impl<T: ?Sized, M> Table<T, M> {
    pub(super) fn with_limit(limit: u32) -> Self {
        Self {
            names: Default::default(),
            pages: Default::default(),
            limit,
        }
    }

    pub(super) fn get(&self, id: u32) -> Option<&T> {
        self.slot(id)?.0.get().map(Arc::as_ref)
    }

    fn slot(&self, id: u32) -> Option<&(OnceLock<Arc<T>>, M)> {
        let page = id.checked_ilog2()?;
        self.pages[page as usize]
            .get()?
            .get((id - (1 << page)) as usize)
    }
}

impl<T: ?Sized + Eq + Hash, M: Default> Table<T, M> {
    pub(super) fn insert(&self, key: impl Borrow<T> + Into<Arc<T>>) -> Option<u32> {
        if let Some(&id) = self.names.read().ok()?.get(key.borrow()) {
            return Some(id);
        }
        // Recheck after dropping the read guard. A concurrent writer can win.
        let mut names = self.names.write().ok()?;
        if let Some(&id) = names.get(key.borrow()) {
            return Some(id);
        }
        if names.len() >= self.limit as usize {
            return None;
        }
        let id = u32::try_from(names.len()).ok()?.checked_add(1)?;
        let page = id.checked_ilog2()?;
        let start = 1usize << page;
        let slots = &self.pages[page as usize];
        // The writer lock serializes initialization. Failed reservations
        // leave all previously published references and IDs intact.
        names.try_reserve(1).ok()?;
        if slots.get().is_none() {
            let mut fresh = Vec::new();
            fresh.try_reserve_exact(start).ok()?;
            fresh.resize_with(start, Default::default);
            slots.set(fresh.into_boxed_slice()).ok()?;
        }
        let value = key.into();
        slots
            .get()?
            .get(id as usize - start)?
            .0
            .set(value.clone())
            .ok()?;
        names.insert(value, id);
        #[cfg(feature = "trace-types")]
        crate::type_trace::table_entries::<T>().fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(id)
    }
}

impl Interner {
    #[cfg(feature = "test-probes")]
    pub fn release_probe(&self) -> impl Fn() -> bool + use<> {
        let weak = Arc::downgrade(&self.0);
        move || weak.upgrade().is_none()
    }

    pub fn shared_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    // A retained receiver keeps its whole query arena alive, including
    // intermediate spellings. Budget the table, not just the final slots.
    pub fn fits(&self, count: usize, bytes: usize) -> bool {
        self.0.paths.names.read().is_ok_and(|names| {
            names.len() <= count
                && names
                    .keys()
                    .try_fold(bytes, |left, name| left.checked_sub(name.len()))
                    .is_some()
        }) && self
            .0
            .types
            .get()
            .is_none_or(|types| types.names.read().is_ok_and(|names| names.len() <= count))
    }

    // A scoped lowering depends on a declaration's binders and cannot
    // use this slot. Never cache a failed or incomplete lowering.
    pub(super) fn parsed(&self, spelling: PathId) -> Option<TyId> {
        let (name, cache) = self.0.paths.slot(spelling.0)?;
        if let Some(&id) = cache.get() {
            return Some(id);
        }
        let id = self.parse(name.get()?)?;
        Some(*cache.get_or_init(|| id))
    }

    pub fn lookup(&self, name: &str) -> Option<PathId> {
        if name.is_empty() {
            return Some(PathId(0));
        }
        self.0
            .paths
            .names
            .read()
            .ok()?
            .get(name)
            .copied()
            .map(PathId)
    }

    pub(super) fn try_intern(&self, name: &str) -> Option<PathId> {
        if name.is_empty() {
            return Some(PathId(0));
        }
        self.0.paths.insert(name).map(PathId)
    }

    pub fn intern(&self, name: &str) -> PathId {
        // Do not give two unrelated declarations a shared fallback identity.
        self.try_intern(name).expect("path table exhausted")
    }

    pub(super) fn try_resolve(&self, id: PathId) -> Option<&str> {
        if id.0 == 0 {
            return Some("");
        }
        self.0.paths.get(id.0)
    }

    pub fn resolve(&self, id: PathId) -> &str {
        self.try_resolve(id)
            .expect("path belongs to a different table")
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn limited(limit: u32) -> Interner {
        let paths = Interner::default();
        paths
            .0
            .types
            .get_or_init(|| Box::new(Table::with_limit(limit)));
        paths
    }

    #[test]
    fn the_last_scope_is_issued_once_and_exhaustion_never_wraps() {
        let paths = Interner::default();
        paths
            .0
            .next_scope
            .store(u32::MAX - 1, std::sync::atomic::Ordering::Relaxed);
        let mut ids = std::thread::scope(|scope| {
            let other = scope.spawn(|| paths.next_scope());
            [paths.next_scope(), other.join().unwrap()]
        });
        ids.sort();
        assert_eq!(ids, [None, Some(u32::MAX - 1)]);
        assert_eq!(paths.next_scope(), None);
    }

    #[test]
    fn exhausted_tables_preserve_existing_ids_and_do_not_publish_new_ones() {
        let paths = Interner(Arc::new(Tables {
            paths: Table::with_limit(1),
            ..Default::default()
        }));
        let first = paths.intern("First");
        assert_eq!(paths.try_intern("Second"), None);
        assert_eq!(paths.lookup("Second"), None);
        assert_eq!(paths.lookup("First"), Some(first));
        assert_eq!(paths.try_intern("First"), Some(first));
        assert!(paths.shared_with(&paths.clone()));
        assert_eq!(paths.try_resolve(PathId(2)), None);
        assert_eq!(paths.resolve(first), "First");
    }

    #[test]
    fn interned_hits_do_not_require_an_exclusive_lock() {
        let paths = Interner::default();
        let local = paths.intern("Item");
        let absolute = paths.intern("::Item");
        assert_ne!(local, absolute);
        std::thread::scope(|scope| {
            let read = paths.0.paths.names.read().unwrap();
            let (send, recv) = std::sync::mpsc::channel();
            let table = &paths;
            scope.spawn(move || {
                let ids = (table.intern("Item"), table.intern("::Item"));
                send.send(ids).ok();
            });
            let received = recv.recv_timeout(std::time::Duration::from_secs(5));
            drop(read);
            assert_eq!(received.unwrap(), (local, absolute));
        });
    }

    #[test]
    fn borrowed_names_survive_growth_and_overlapping_interns() {
        let paths = Interner::default();
        assert_eq!(paths.resolve(paths.intern("")), "");
        let id = paths.intern("A::Café");
        let before = paths.resolve(id);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    for i in 0..1024 {
                        let name = format!("Mod::{i}");
                        let other = paths.intern(&name);
                        assert_eq!(paths.resolve(other), name);
                    }
                    assert_eq!(paths.intern("A::Café"), id);
                });
            }
        });
        assert!(std::ptr::eq(paths.resolve(id), before));
        assert_eq!(paths.0.paths.names.read().unwrap().len(), 1025);
        assert_ne!(paths.intern("::A::Café"), id);
    }
}
