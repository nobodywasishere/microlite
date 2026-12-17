//! Append-only names shared by the indexes of one server.
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, RwLock},
};

/// Identity of a spelling within one server. A leading `::` bypasses
/// lexical scopes, so only name resolution may remove it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PathId(u32);

#[derive(Clone, Default)]
pub(crate) struct Interner(Arc<Paths>);

// Page k holds IDs [2^k, 2^(k+1)). Pages never move, so a reader can
// borrow a spelling while an expansion interns more paths on another thread.
type Page = Box<[OnceLock<Arc<str>>]>;
#[derive(Default)]
struct Paths {
    names: RwLock<HashMap<Arc<str>, PathId>>,
    pages: [OnceLock<Page>; u32::BITS as usize],
}

impl Interner {
    pub(crate) fn shared_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn lookup(&self, name: &str) -> Option<PathId> {
        if name.is_empty() {
            return Some(PathId(0));
        }
        self.0.names.read().unwrap().get(name).copied()
    }

    pub(crate) fn intern(&self, name: &str) -> PathId {
        if let Some(id) = self.lookup(name) {
            return id;
        }
        // Another index may have inserted the name since the read.
        let mut names = self.0.names.write().unwrap();
        if let Some(&id) = names.get(name) {
            return id;
        }
        let id = PathId(u32::try_from(names.len() + 1).expect("path table exhausted"));
        let text = Arc::<str>::from(name);
        self.slot(id).set(text.clone()).unwrap();
        names.insert(text, id);
        id
    }

    fn slot(&self, id: PathId) -> &OnceLock<Arc<str>> {
        let page = id.0.ilog2() as usize;
        let start = 1 << page;
        &self.0.pages[page].get_or_init(|| (0..start).map(|_| OnceLock::new()).collect())
            [id.0 as usize - start]
    }

    pub(crate) fn resolve(&self, id: PathId) -> &str {
        if id.0 == 0 {
            return "";
        }
        self.slot(id).get().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interned_hits_do_not_require_an_exclusive_lock() {
        let paths = Interner::default();
        let local = paths.intern("Item");
        let absolute = paths.intern("::Item");
        assert_ne!(local, absolute);
        std::thread::scope(|scope| {
            let read = paths.0.names.read().unwrap();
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
        assert_eq!(paths.0.names.read().unwrap().len(), 1025);
        assert_ne!(paths.intern("::A::Café"), id);
    }
}
