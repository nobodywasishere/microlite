//! Retry only bounded, intact method fragments. The cached result is syntax
//! evidence, never a resolved receiver, overload set or call-site binding.
use super::{BlockInputs, Declaration, Document, Limits, Node, Summary};
use std::{cell::Cell, sync::OnceLock};

// A retry runs only synchronous index walks. Keep their nested expression,
// guard and assignment walks on the same budget, restoring it on unwind.
thread_local! {
    static RETRY: Cell<bool> = const { Cell::new(false) };
}

struct Restore(bool);

impl Drop for Restore {
    fn drop(&mut self) {
        RETRY.set(self.0);
    }
}

pub(super) fn wider<T>(walk: impl FnOnce() -> T) -> T {
    let _restore = Restore(RETRY.replace(true));
    walk()
}

pub(super) fn budget(index: usize) -> usize {
    if RETRY.get() {
        index * Limits::DECLARED_FLOW / Limits::INDEX_FLOW_STEPS
    } else {
        index
    }
}

pub(super) fn depth(index: u8) -> u8 {
    if RETRY.get() { index * 2 } else { index }
}

#[derive(Clone, Default)]
struct Result {
    ty: Option<Summary>,
    inputs: Option<BlockInputs>,
    return_limited: bool,
    inputs_limited: bool,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Deferred {
    source: Box<str>,
    start: usize,
    #[serde(skip)]
    scope: Option<u32>,
    #[serde(skip)]
    result: OnceLock<Result>,
}

impl Deferred {
    #[cfg(test)]
    pub(super) fn start(&self) -> usize {
        self.start
    }

    pub(super) fn shift(&mut self, delta: isize) {
        self.start = (self.start as isize + delta) as usize;
    }

    pub(super) fn source(&self) -> &str {
        &self.source
    }

    pub(super) fn new(doc: &Document, node: Node) -> Option<Box<Self>> {
        if node.kind() != "method_def"
            || node.has_error()
            || node.byte_range().len() > Limits::RETRY_BODY_BYTES
        {
            return None;
        }
        Some(Box::new(Self {
            source: doc.fragment(node),
            start: node.start_byte(),
            scope: None,
            result: OnceLock::new(),
        }))
    }

    pub(super) fn reset(&mut self, scope: Option<u32>) {
        self.scope = scope;
        self.result.take();
    }

    fn resolve(&self, d: &Declaration) -> &Result {
        self.result.get_or_init(|| {
            let doc = Document::new(&mut crate::parser(), self.source.to_string(), 0);
            let Some(method) = super::method_fragment(&doc) else {
                return Result::default();
            };
            wider(|| {
                let mut result = Result::default();
                if d.summary_limited {
                    let (mut ty, hit) =
                        Limits::isolated(|| super::summarize(&d.paths, &doc, method));
                    if let Some(Summary::Named(name)) = &mut ty
                        && let Some(scope) = self.scope
                        && let Some(vars) = crate::types::generics::forall(&d.signature)
                    {
                        name.bind(scope, &vars);
                    }
                    result.ty = ty;
                    result.return_limited = hit.is_some();
                }
                if d.block_inputs_limited {
                    let ((_, mut inputs), hit) =
                        Limits::isolated(|| super::yields(&d.paths, &doc, method, &d.parameters));
                    if let BlockInputs::Sites(sites) = &mut inputs {
                        for site in sites {
                            site.start += self.start;
                        }
                        result.inputs = Some(inputs);
                    }
                    result.inputs_limited = hit.is_some();
                }
                result
            })
        })
    }
}

impl Declaration {
    pub fn summary(&self) -> (Option<&Summary>, bool) {
        if self.summary_limited
            && let Some(fragment) = self.deferred()
        {
            let result = fragment.resolve(self);
            if let Some(ty) = &result.ty {
                return (Some(ty), result.return_limited);
            }
        }
        (self.ty.as_ref(), self.summary_limited)
    }

    pub fn yield_inputs(&self) -> (&BlockInputs, bool) {
        if self.block_inputs_limited
            && let Some(fragment) = self.deferred()
        {
            let result = fragment.resolve(self);
            if let Some(inputs) = &result.inputs {
                return (inputs, result.inputs_limited);
            }
        }
        (&self.block_inputs, self.block_inputs_limited)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Index, Interner};

    fn index(source: String) -> Index {
        Index::fragment(&mut crate::parser(), source, "Example").unwrap()
    }

    #[test]
    fn only_the_requested_method_is_retried_and_failures_are_cached_too() {
        let padding = "  1\n".repeat(Limits::INDEX_FLOW_STEPS);
        let huge = "  1\n".repeat(Limits::DECLARED_FLOW);
        let idx = index(format!(
            "def short\n  1\nend\ndef slow\n{padding}  :ok\nend\ndef huge\n{huge}  true\nend"
        ));
        let [short, slow, huge] = idx.declarations.as_slice() else {
            panic!()
        };
        assert!(short.deferred().is_none());
        let slow_cache = &slow.deferred().unwrap().result;
        let huge_cache = &huge.deferred().unwrap().result;
        assert!(slow_cache.get().is_none());
        assert!(!slow.yield_inputs().1);
        assert!(slow_cache.get().is_none());
        assert!(matches!(slow.summary(), (Some(Summary::Named(t)), false) if t.as_str()=="Symbol"));
        assert!(slow_cache.get().is_some());
        assert!(huge_cache.get().is_none());
        for _ in 0..2 {
            assert_eq!(huge.summary(), (None, true));
            assert!(huge_cache.get().is_some());
        }
        assert_eq!(budget(Limits::INDEX_FLOW_STEPS), Limits::INDEX_FLOW_STEPS);
    }

    #[test]
    fn oversized_fragments_and_explicit_returns_stay_out_of_the_retry_cache() {
        let text = "x".repeat(Limits::INDEX_BODY_BYTES);
        let too_big = "x".repeat(Limits::RETRY_BODY_BYTES);
        let idx = index(format!(
            "def within\n  \"{text}\"\nend\ndef outside\n  \"{too_big}\"\nend\ndef typed : String\n  \"{text}\"\nend"
        ));
        let [within, outside, typed] = idx.declarations.as_slice() else {
            panic!()
        };
        assert!(within.summary_limited && within.ty.is_none());
        assert!(
            matches!(within.summary(), (Some(Summary::Named(t)),false) if t.as_str()=="String")
        );
        assert!(outside.deferred().is_none());
        assert_eq!(outside.summary(), (None, true));
        assert!(typed.deferred().is_none());
    }

    #[test]
    fn refreshing_foreign_paths_discards_materialized_evidence() {
        let padding = "  1\n".repeat(Limits::INDEX_FLOW_STEPS);
        let mut idx = index(format!("def slow\n{padding}  :ok\nend"));
        let d = &mut idx.declarations[0];
        assert!(matches!(d.summary(), (Some(Summary::Named(_)), false)));
        let paths = Interner::default();
        d.rebind(&paths);
        assert!(d.deferred().unwrap().result.get().is_none());
        assert!(
            matches!(d.summary(), (Some(Summary::Named(t)),false) if t == &paths.typed("Symbol"))
        );
    }

    #[test]
    fn retry_keeps_original_yield_offsets_and_separates_return_and_block_limits() {
        let yields = "  yield :ok\n".repeat(Limits::INDEX_YIELD_SITES + 1);
        let wide = ["1"; Limits::INDEX_TUPLE_WIDTH + 1].join(",");
        let source =
            format!("def other; end\nprivate def visit(&)\n{yields}  {{true, {{{wide}}}}}\nend");
        let expected = source
            .match_indices("yield")
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let idx = index(source);
        let d = &idx.declarations[1];
        assert!(d.summary_limited && d.block_inputs_limited);
        let ((inputs, limited), hit) = Limits::capture(|| d.yield_inputs());
        assert_eq!(hit, None);
        assert!(!limited);
        let BlockInputs::Sites(sites) = inputs else {
            panic!()
        };
        assert_eq!(sites.iter().map(|s| s.start).collect::<Vec<_>>(), expected);
        assert!(
            matches!(d.summary(), (Some(Summary::Tuple(parts)),true) if matches!(&**parts, [Summary::Named(_),Summary::Unknown]))
        );
    }
}
