//! Completion after a single dot in a runtime or macro expression.
use super::{
    Analysis, Candidates,
    CompletionKind::{Constructor, Method},
    Document,
};
use microlite_syntax::{ancestors, in_text};
use tree_sitter::Node;

// A dangling dot can consume the next line as the method name.
// Locate the expression immediately to its left even in an ERROR node.
fn receiver<'a>(doc: &Document, leaf: Node<'a>, end: usize) -> Option<Node<'a>> {
    ancestors(leaf)
        // Do not absorb the surrounding call in a bare argument (puts user.).
        .take_while(|n| {
            n.kind() != "argument_list" || n.end_byte() != end || doc.source(*n).ends_with(')')
        })
        .filter(|n| n.end_byte() == end)
        .filter(|n| match n.kind() {
            "expressions" => doc.source(*n).starts_with('('),
            "call"
            | "implicit_object_call"
            | "constant"
            | "identifier"
            | "instance_var"
            | "self"
            | "string"
            | "integer"
            | "float"
            | "array"
            | "tuple"
            | "hash"
            | "named_tuple"
            | "regex"
            | "index_call"
            | "generic_instance_type"
            | "pointerof"
            | "true"
            | "false"
            | "char"
            | "symbol"
            | "nil" => true,
            _ => false,
        })
        .last()
}

pub(super) fn complete(ctx: &Analysis<'_>, left: &str, out: &mut Candidates<'_>) {
    let end = left.trim_end().len();
    if end == 0 || left.ends_with('.') {
        return;
    }
    let Some(leaf) = ctx
        .doc
        .tree
        .root_node()
        .named_descendant_for_byte_range(end - 1, end)
    else {
        return;
    };
    if left.ends_with('&') && ctx.doc.macro_context(leaf) && !in_text(leaf) {
        if let Some(ty) = ctx.shorthand_type(leaf, end, 0) {
            for (_, d) in ctx.api_members(&ty) {
                out.method(d);
            }
        }
        return;
    }
    let Some(obj) = receiver(ctx.doc, leaf, end) else {
        return;
    };
    if ctx.doc.macro_context(obj) {
        for (_, d) in ctx.macro_members(obj) {
            out.method(d);
        }
        return;
    }
    runtime_members(ctx, obj, out);
}

fn runtime_members<'a>(ctx: &Analysis<'a>, obj: Node<'a>, out: &mut Candidates<'_>) {
    let Some(recv) = ctx.receiver(obj, 0) else {
        return;
    };
    // A suggestion must be accessible on every known alternative.
    // Unknown arms retain useful candidates while editing.
    for (_, d) in ctx.visible_members(obj, &recv) {
        if d.name != "initialize" {
            out.method(d);
        }
    }
    if !recv.class
        && ctx
            .program
            .files
            .iter()
            .any(|(_, index)| index.constants.contains_key("Object"))
    {
        // These two casts are language operations with method syntax.
        out.add(
            "as",
            Method,
            "as(Type)",
            Some("Casts the receiver to the given type. Raises if the cast fails."),
        );
        out.add(
            "as?",
            Method,
            "as?(Type)",
            Some("Casts the receiver to the given type, returning nil if the cast fails."),
        );
    }
    if recv.class
        && let Some(ctor) = ctx.constructor(obj, &recv)
    {
        out.add(
            "new",
            Constructor,
            &ctor.signature,
            ctor.documentation.as_deref(),
        );
    }
}
