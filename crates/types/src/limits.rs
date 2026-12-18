//! Resource limits shared by type construction and its callers.
mod index;
mod semantic;
use std::cell::Cell;
#[cfg(feature = "trace-types")]
use std::{cell::RefCell, collections::BTreeMap};

pub struct Limits;

#[derive(Clone, Copy)]
enum Capture {
    Off,
    Pending,
    Hit(&'static str),
}

thread_local! {
    static FIRST: Cell<Capture> = const { Cell::new(Capture::Off) };
    #[cfg(feature = "trace-types")]
    static COUNTS: RefCell<Option<BTreeMap<&'static str, usize>>> = const { RefCell::new(None) };
}

// A panic in a child must not change which limit its caller sees.
struct Restore(Capture);

impl Drop for Restore {
    fn drop(&mut self) {
        FIRST.set(self.0);
    }
}

impl Limits {
    /// Bound recursion on deeply nested or malformed source types.
    pub const TYPE_PARSE_DEPTH: usize = 128;
    /// Accept the full syntax tree when interning its semantic nodes.
    pub const TYPE_LOWER_DEPTH: usize = Self::TYPE_PARSE_DEPTH;
    /// Bound recursive formatting of canonical labels independently of queries.
    pub const TYPE_RENDER_DEPTH: usize = Self::TYPE_LOWER_DEPTH;
    /// After this many nested partial types, keep the original editor label.
    pub const COMPACT_DEPTH: usize = 32;
    /// Prevent synthesized type spellings from growing without bound in joins.
    pub const TYPE_BYTES: usize = 4096;
    /// Distinct concrete alternatives in a join. Nil and unknown are flags.
    pub const UNION_ARMS: usize = 64;
    /// Rows scanned when joining element types of array and hash literals.
    pub const COLLECTION_ITEMS: usize = 16_384;
    /// Width of a positional type or a literal materialized by the macro editor.
    pub const LITERAL_ITEMS: usize = 32;

    /// Collect the first semantic limit hit on this thread. A successful
    /// nested capture also contributes to its parent, but siblings start fresh.
    pub fn capture<T>(f: impl FnOnce() -> T) -> (T, Option<&'static str>) {
        let mut parent = Restore(FIRST.replace(Capture::Pending));
        let value = f();
        let Capture::Hit(name) = FIRST.get() else {
            return (value, None);
        };
        if matches!(parent.0, Capture::Pending) {
            parent.0 = Capture::Hit(name);
        }
        (value, Some(name))
    }

    /// Deferred evidence has independent consumers. Record its own limit and
    /// let the reader propagate it, including on subsequent cache hits.
    pub fn isolated<T>(f: impl FnOnce() -> T) -> (T, Option<&'static str>) {
        let _parent = Restore(FIRST.replace(Capture::Off));
        Self::capture(f)
    }

    // A label can fall back to its original spelling without losing evidence,
    // even if the failure happens while reparsing it for abbreviation.
    pub(crate) fn rendering<T>(f: impl FnOnce() -> T) -> T {
        let _parent = Restore(FIRST.replace(Capture::Off));
        f()
    }

    /// Call only on the fallback path, never for ordinary unknown answers.
    #[cold]
    pub fn hit(name: &'static str) {
        if matches!(FIRST.get(), Capture::Pending) {
            FIRST.set(Capture::Hit(name));
        }
        #[cfg(feature = "trace-types")]
        COUNTS.with_borrow_mut(|counts| {
            if let Some(counts) = counts {
                *counts.entry(name).or_default() += 1;
            }
        });
    }

    pub fn fits_type(name: &str) -> bool {
        if name.len() > Self::TYPE_BYTES {
            Self::hit("TYPE_BYTES");
            return false;
        }
        true
    }

    pub(crate) fn descend(depth: usize, name: &'static str) -> Option<usize> {
        depth.checked_sub(1).or_else(|| {
            Self::hit(name);
            None
        })
    }

    /// Start a fresh snapshot measurement on this thread.
    #[cfg(feature = "trace-types")]
    pub fn start() {
        COUNTS.set(Some(BTreeMap::new()));
    }

    /// Stop counting and return every hit, including repeated hits in one query.
    #[cfg(feature = "trace-types")]
    pub fn take() -> BTreeMap<&'static str, usize> {
        COUNTS.take().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Interner, parse::Syntax, unions};

    #[test]
    fn nested_captures_keep_the_first_hit_and_restore_on_unwind() {
        Limits::hit("OUTSIDE");
        let parent = Limits::capture(|| {
            let failed = std::panic::catch_unwind(|| {
                Limits::capture(|| {
                    Limits::hit("PANIC");
                    panic!("aborted query")
                })
            });
            assert!(failed.is_err());
            let child = Limits::capture(|| {
                Limits::hit("FIRST");
                Limits::hit("SECOND");
                17
            });
            assert_eq!(child, (17, Some("FIRST")));
            assert_eq!(Limits::capture(|| ()), ((), None));
            Limits::hit("LATER");
            child.0
        });
        assert_eq!(parent, (17, Some("FIRST")));
        assert_eq!(Limits::capture(|| ()), ((), None));
    }

    #[test]
    fn unknowns_and_invalid_syntax_are_not_limit_hits() {
        assert_eq!(Limits::capture(|| unions::join(["_"])), (None, None));
        assert_eq!(Limits::capture(|| Syntax::parse("Box(")), (None, None));
        let deep = format!("T{}", "?".repeat(Limits::TYPE_PARSE_DEPTH));
        assert_eq!(
            Limits::capture(|| Syntax::parse(&deep)),
            (None, Some("TYPE_PARSE_DEPTH"))
        );
    }

    #[test]
    fn joins_and_tuple_filling_report_width_and_byte_limits() {
        let join = |n| unions::join((0..n).map(|i| format!("T{i}")));
        let (ty, limit) = Limits::capture(|| join(Limits::UNION_ARMS));
        assert!(ty.is_some() && limit.is_none());
        assert_eq!(
            Limits::capture(|| join(Limits::UNION_ARMS + 1)),
            (None, Some("UNION_ARMS"))
        );

        let exact = "A".repeat(Limits::TYPE_BYTES);
        assert_eq!(
            Limits::capture(|| unions::join([&exact])),
            (Some(exact.clone()), None)
        );
        assert_eq!(
            Limits::capture(|| unions::join([&exact, "B"])),
            (None, Some("TYPE_BYTES"))
        );
        assert_eq!(
            Limits::capture(|| unions::join([format!("{exact}A")])),
            (None, Some("TYPE_BYTES"))
        );

        let paths = Interner::default();
        let dest = paths.instance("{_}");
        let source = paths.instance(&format!("{{{exact}}}"));
        let (filled, limit) = Limits::capture(|| dest.fill_tuple(&paths, &source));
        assert!(filled.is_none());
        assert_eq!(limit, Some("TYPE_BYTES"));
    }

    #[test]
    fn editor_abbreviation_limits_leave_semantic_evidence_intact() {
        for n in [Limits::COMPACT_DEPTH, Limits::TYPE_PARSE_DEPTH] {
            let label = format!("{}T | _{}", "Box(".repeat(n), ")".repeat(n));
            assert_eq!(
                Limits::capture(|| unions::compact(label.clone())),
                (label, None)
            );
        }
    }

    #[cfg(feature = "trace-types")]
    #[test]
    fn snapshot_counters_are_opt_in_thread_local_and_count_every_hit() {
        Limits::start();
        Limits::hit("DISCARDED");
        Limits::start();
        std::thread::spawn(|| {
            Limits::hit("OTHER");
            assert!(Limits::take().is_empty());
        })
        .join()
        .unwrap();
        let (_, first) = Limits::capture(|| {
            Limits::hit("A");
            Limits::hit("A");
            Limits::rendering(|| Limits::hit("B"));
        });
        assert_eq!(first, Some("A"));
        assert_eq!(Limits::take(), BTreeMap::from([("A", 2), ("B", 1)]));
        Limits::hit("IGNORED");
        assert!(Limits::take().is_empty());
    }
}
