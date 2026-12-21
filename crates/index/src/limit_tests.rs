use super::*;
use crate::DeclarationKind;

#[cfg(target_pointer_width = "64")]
#[test]
fn indexed_return_slots_fit_in_64_bytes() {
    assert!(size_of::<Option<Summary>>() <= 64);
}

fn index(source: String) -> Index {
    Index::fragment(&mut crate::parser(), source, "Example").unwrap()
}

#[test]
fn only_an_attempt_past_the_last_step_marks_a_flow_incomplete() {
    let doc = Document::new(&mut crate::parser(), "1".into(), 0);
    let value = doc.tree.root_node().named_child(0).unwrap();
    let (flow, hit) = Limits::capture(|| flow::Flow::collect(&doc, value, 1));
    assert!(flow.is_some());
    assert_eq!(hit, None);
    let (flow, hit) = Limits::capture(|| flow::Flow::collect(&doc, value, 0));
    assert!(flow.is_none());
    assert_eq!(hit, Some("INDEX_FLOW_STEPS"));
}

#[test]
fn a_truncated_tuple_keeps_its_siblings_and_does_not_taint_yields() {
    let fields = ["1"; Limits::INDEX_TUPLE_WIDTH].join(", ");
    let index = index(format!(
        "def fits\n  {{{fields}}}\nend\n\
         def partial\n  yield 1\n  {{true, {{{fields}, 2}}}}\nend\n\
         def other\n  1\nend"
    ));
    let [fits, partial, other] = index.declarations.as_slice() else {
        panic!("expected three methods")
    };
    assert!(!fits.summary_limited);
    assert!(
        matches!(&fits.ty, Some(Summary::Tuple(parts)) if parts.len() == Limits::INDEX_TUPLE_WIDTH)
    );
    assert!(partial.summary_limited);
    let Some(Summary::Tuple(parts)) = &partial.ty else {
        panic!("partial tuple was lost")
    };
    assert!(matches!(&**parts, [Summary::Named(ty), Summary::Unknown] if ty.as_str() == "Bool"));
    assert!(!partial.block_inputs_limited);
    assert!(matches!(partial.block_inputs, BlockInputs::Sites(_)));
    assert!(!other.summary_limited);
}

#[test]
fn yield_caps_are_local_to_the_block_inputs() {
    let sites = "  yield 1\n".repeat(Limits::INDEX_YIELD_SITES);
    let args = ["1"; Limits::INDEX_YIELD_ARGS].join(", ");
    let index = index(format!(
        "def fits : Nil\n{sites}end\n\
         def many : Nil\n{sites}  yield 2\nend\n\
         def wide\n  yield {args}, 2\n  1\nend"
    ));
    let [fits, many, wide] = index.declarations.as_slice() else {
        panic!("expected three methods")
    };
    assert!(!fits.block_inputs_limited);
    assert!(
        matches!(&fits.block_inputs, BlockInputs::Sites(s) if s.len() == Limits::INDEX_YIELD_SITES)
    );
    for method in [many, wide] {
        assert!(method.block_inputs_limited);
        assert!(matches!(method.block_inputs, BlockInputs::Unknown));
        assert!(!method.summary_limited);
        assert!(matches!(method.ty, Some(Summary::Named(_))));
    }
}

#[test]
fn oversized_bodies_do_not_obscure_explicit_results_or_ordinary_unknowns() {
    let long = "x".repeat(Limits::INDEX_BODY_BYTES);
    let index = index(format!(
        "def inferred\n  \"{long}\"\nend\n\
         def annotated : String\n  \"{long}\"\nend\n\
         def unknown\n  1 + 2\nend"
    ));
    let [inferred, annotated, unknown] = index.declarations.as_slice() else {
        panic!("expected three methods")
    };
    assert!(inferred.summary_limited && inferred.ty.is_none());
    assert!(!annotated.summary_limited);
    assert!(matches!(&annotated.ty, Some(Summary::Named(ty)) if ty.as_str() == "String"));
    assert!(unknown.ty.is_none() && !unknown.summary_limited);
}

#[test]
fn deep_constant_projection_is_local_to_its_initializer() {
    let chain = ".item".repeat(usize::from(Limits::INDEX_CONSTANT_DEPTH));
    let index = index(format!(
        "FIRST = Widget.new{chain}\nSECOND = Widget.new{chain}.item"
    ));
    let [first, second] = index.declarations.as_slice() else {
        panic!("expected two constants")
    };
    assert!(!first.summary_limited && first.ty.is_some());
    assert!(second.summary_limited && second.ty.is_none());
}

#[cfg(feature = "trace-types")]
#[test]
fn nested_write_scans_charge_the_enclosing_yield_budget_once() {
    // An explicit return restriction bypasses the much smaller method walk.
    let statements = "  1\n".repeat(Limits::INDEX_INPUT_STEPS);
    Limits::start();
    let result = index(format!(
        "def emit(value) : Nil\n{statements}  yield value\nend"
    ));
    let counts = Limits::take();
    assert!(result.declarations[0].block_inputs_limited);
    assert_eq!(counts.get("INDEX_INPUT_STEPS"), Some(&1));
    assert!(!counts.contains_key("INDEX_WRITE_STEPS"));
    assert!(!counts.contains_key("INDEX_FLOW_STEPS"));
}

#[test]
fn class_call_shape_keeps_every_slot_without_charging_for_unused_inputs() {
    let args = ["0"; Limits::INDEX_SEND_ARGS + 1].join(", ");
    let index = index(format!(
        "TABLE = Store.literal({args}, last: 1)\nITEM = Store.new({args}, last: 1)\n\
         def make\n  Store.fetch({args}, last: 1)\nend"
    ));
    assert_eq!(index.declarations.len(), 3);
    for d in &index.declarations {
        let Some(Summary::ClassCall { call, .. }) = &d.ty else {
            panic!("{}", d.name)
        };
        let args = call.args.as_ref().unwrap();
        assert_eq!(args.labels.len(), Limits::INDEX_SEND_ARGS + 2);
        assert_eq!(args.labels.last().unwrap().as_deref(), Some("last"));
        assert!(!d.summary_limited, "{}", d.name);
        if d.kind == DeclarationKind::Constant {
            assert!(args.inputs.is_empty());
        }
    }
}

#[test]
fn only_a_new_symbolic_exit_can_exhaust_the_join_budget() {
    let mut arms = Vec::new();
    for i in 0..Limits::INDEX_ALTERNATIVES {
        add_alternative(&mut arms, Summary::Pack(i)).unwrap();
    }
    let (ok, hit) = Limits::capture(|| add_alternative(&mut arms, Summary::Pack(0)));
    assert_eq!((ok, hit), (Some(()), None));
    let (overflow, hit) = Limits::capture(|| add_alternative(&mut arms, Summary::Unknown));
    assert_eq!((overflow, hit), (None, Some("INDEX_ALTERNATIVES")));
    assert_eq!(arms.len(), Limits::INDEX_ALTERNATIVES);
}

#[test]
fn duplicates_still_pay_for_traversal() {
    let body = "return 1 if flag\n".repeat(Limits::INDEX_FLOW_STEPS);
    let (idx, hit) = Limits::capture(|| index(format!("def lookup(flag)\n{body}1\nend")));
    assert_eq!(hit, Some("INDEX_FLOW_STEPS"));
    assert!(idx.declarations[0].summary_limited);
}
