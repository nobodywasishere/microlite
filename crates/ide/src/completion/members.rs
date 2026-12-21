//! Completion after a single dot in a runtime or macro expression.
use super::{
    Candidates,
    CompletionKind::{Constructor, Method},
    Ctx, Document,
};
use microlite_syntax::{ancestors, in_text};
use microlite_types::Receiver;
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

pub(super) fn complete(ctx: &Ctx<'_>, left: &str, out: &mut Candidates<'_>) {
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
            out.macro_methods(ctx.api_members(&ty));
        }
        return;
    }
    if left.ends_with('&') && leaf.is_error() {
        if let Some(recv) = ctx.shorthand_receiver(leaf, 0) {
            runtime_members(ctx, leaf, recv, out);
        }
        return;
    }
    // In a shorthand call the method token includes its leading dot.
    // The token on the left may be a keyword, a comma or an ampersand.
    let dot = left.len();
    if let Some(method) = ctx
        .doc
        .tree
        .root_node()
        .named_descendant_for_byte_range(dot, dot + 1)
        && let Some(call) = method
            .parent()
            .filter(|n| n.kind() == "implicit_object_call")
        && call.child_by_field_name("method") == Some(method)
    {
        if let Some(recv) = ctx.shorthand_receiver(call, 0) {
            runtime_members(ctx, call, recv, out);
        }
        return;
    }
    let Some(obj) = receiver(ctx.doc, leaf, end) else {
        return;
    };
    if ctx.doc.macro_context(obj) {
        out.macro_methods(ctx.macro_members(obj));
        return;
    }
    match ctx.receiver(obj, 0) {
        Some(recv) if !recv.name.is_unknown() => runtime_members(ctx, obj, recv, out),
        Some(_) => unknown_members(ctx, obj, out),
        None => {
            // Unresolved names (including typos) aren't evidence of a value.
            let name = obj.child_by_field_name("method").unwrap_or(obj);
            if ctx.local_value(obj)
                || !ctx
                    .resolved_targets(name, name.start_byte(), false)
                    .is_empty()
            {
                unknown_members(ctx, obj, out);
            }
        }
    }
}

// Only broaden a completely unknown value. An empty prefix asks for the
// common Object API, then the editor re-queries as the user types.
fn unknown_members(ctx: &Ctx<'_>, obj: Node, out: &mut Candidates<'_>) {
    out.incomplete = true;
    for (_, d) in ctx.object_members(obj, out.include) {
        out.method(d);
    }
    if out.prefix.is_empty() {
        return;
    }
    for (uri, d) in ctx.declarations() {
        if !d.name.starts_with(out.prefix)
            || !d.callable()
            || d.class_method
            || d.owner().is_empty()
            || d.private
            || d.protected
            || d.name == "initialize"
            || d.macro_scope.is_some()
            || !(out.include)(uri, d)
            || out.seen.contains_key(&d.name)
        {
            continue;
        }
        out.add_owned(
            d.owner(),
            &d.name,
            Method,
            &format!("Possible match: {}#{}", d.owner(), d.name),
            None,
        );
        if out.items.len() >= 100 || (ctx.cancelled)() {
            break;
        }
    }
}

fn runtime_members<'a>(ctx: &Ctx<'a>, obj: Node<'a>, recv: Receiver, out: &mut Candidates<'_>) {
    // A suggestion must be accessible on every known alternative.
    // Unknown arms retain useful candidates while editing.
    for (_, d) in ctx.visible_members(obj, &recv, out.include) {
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
        && let Some(ctor) = ctx.constructor(obj, &recv, out.include)
    {
        out.add_owned(
            ctor.owner(),
            "new",
            Constructor,
            &super::doc_signature(ctor, "new"),
            ctor.documentation.as_deref(),
        );
    }
}
