//! Snapshot and memory instrumentation, excluded from production builds.
use std::{cell::RefCell, collections::BTreeSet};

use std::sync::atomic::{AtomicUsize, Ordering};

static PATHS: AtomicUsize = AtomicUsize::new(0);
static NODES: AtomicUsize = AtomicUsize::new(0);

// Tables may be shared across threads. Count an entry once on insertion
// and subtract all its table's entries when the final owner drops.
pub(crate) fn table_entries<T: ?Sized + 'static>() -> &'static AtomicUsize {
    if std::any::TypeId::of::<T>() == std::any::TypeId::of::<str>() {
        &PATHS
    } else {
        &NODES
    }
}

/// Live interned spellings and type nodes across the benchmark process.
pub fn live_type_counts() -> (usize, usize) {
    (PATHS.load(Ordering::Relaxed), NODES.load(Ordering::Relaxed))
}

thread_local! {
    static TYPES: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

pub(crate) fn record<T: AsRef<str>>(ty: T) -> T {
    let text = ty.as_ref();
    // The empty owner denotes top-level scope and isn't a type.
    if !text.is_empty() {
        TYPES.with_borrow_mut(|types| {
            if !types.contains(text) {
                types.insert(text.to_owned());
            }
        });
    }
    ty
}

/// Drain all distinct type spellings observed by this thread, in lexical order.
pub fn take_type_trace() -> Vec<String> {
    TYPES.take().into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_is_sorted_deduplicated_and_drained_per_thread() {
        record("Zulu");
        record("Alpha");
        record("Zulu");
        std::thread::spawn(|| {
            assert!(take_type_trace().is_empty());
            record("Other");
            assert_eq!(take_type_trace(), ["Other"]);
        })
        .join()
        .unwrap();
        assert_eq!(take_type_trace(), ["Alpha", "Zulu"]);
        assert!(take_type_trace().is_empty());
    }
}
