//! Bare names, qualified paths and identifiers inside a macro or template.
use super::{Candidates, CompletionKind::*, Ctx};
use microlite_index::DeclarationKind;
use microlite_semantics::analysis::{MACRO_VARIABLES, constant};
use microlite_syntax::{ancestors, word};
use microlite_types::Receiver;
use tree_sitter::Node;

fn context_at<'a>(ctx: &Ctx<'a>, byte: usize) -> Option<Node<'a>> {
    let root = ctx.doc.tree.root_node();
    // Trailing whitespace belongs to the outer syntax node. Anchor
    // completion to the preceding statement list when still inside it.
    let last = ctx.doc.text[..byte].trim_end().len();
    last.checked_sub(1)
        .filter(|_| last < byte)
        .and_then(|i| root.named_descendant_for_byte_range(i, last))
        .and_then(|prev| {
            ancestors(prev).find(|n| {
                matches!(n.kind(), "expressions" | "then") && (last..=byte).contains(&n.end_byte())
            })
        })
        .or_else(|| ctx.token(byte))
}

pub(super) fn complete(ctx: &Ctx<'_>, byte: usize, path: Option<&str>, out: &mut Candidates<'_>) {
    let context = context_at(ctx, byte);
    let namespace = path.map(|left| namespace(ctx, context, left));
    let macro_node = context.filter(|n| ctx.doc.macro_context(*n));
    if let Some(node) = macro_node
        && ctx.macro_kind_position(node)
    {
        if let Some(api) = ctx.macro_api()
            && namespace.as_deref().unwrap_or("").is_empty()
        {
            for (uri, d) in api.types() {
                if (out.include)(uri, d) {
                    out.add(&d.name, Class, &d.signature, d.documentation.as_deref());
                }
            }
        }
        return;
    }
    if namespace.is_none() {
        if let Some(node) = macro_node {
            macro_names(ctx, node, byte, out);
        }
        literals(out);
        if macro_node.is_none()
            && let Some(node) = context
        {
            locals(ctx, node, byte, out);
        }
    }
    let owner = context.map(|node| ctx.implicit(node));
    if namespace.is_none()
        && let Some(recv) = &owner
    {
        for d in ctx.implicit_members(recv, out.prefix, macro_node.is_some(), out.include) {
            out.method(ctx, d);
        }
    }
    declarations(
        ctx,
        owner.as_ref(),
        namespace.as_deref(),
        macro_node.is_some(),
        out,
    );
}

fn namespace(ctx: &Ctx<'_>, context: Option<Node<'_>>, left: &str) -> String {
    let offset = left.trim_end_matches(|c| word(c) || c == ':').len();
    let scope = &left[offset..];
    if scope.is_empty() {
        String::new()
    } else {
        context.map_or_else(|| scope.to_string(), |n| ctx.namespace(n, scope))
    }
}

fn literals(out: &mut Candidates<'_>) {
    if !out.prefix.is_empty() {
        for (literal, ty) in [("true", "Bool"), ("false", "Bool"), ("nil", "Nil")] {
            out.add(literal, Literal, ty, Some("Crystal literal"));
        }
    }
}

fn macro_names<'a>(ctx: &Ctx<'a>, node: Node<'a>, byte: usize, out: &mut Candidates<'_>) {
    for (name, ty) in MACRO_VARIABLES {
        out.add(name, Variable, ty, None);
    }
    for id in ctx.bindings(node, byte) {
        let ty = ctx.macro_local_type(id);
        out.add(
            ctx.doc.source(id),
            Variable,
            ty.as_deref().unwrap_or("macro variable"),
            None,
        );
    }
    if let Some(api) = ctx.macro_api() {
        out.macro_methods(ctx, api.methods("Crystal::Macros"));
    }
}

fn locals<'a>(ctx: &Ctx<'a>, node: Node<'a>, byte: usize, out: &mut Candidates<'_>) {
    for id in ctx.bindings(node, byte) {
        out.add(ctx.doc.source(id), Variable, "local", None);
    }
    for (name, local) in ctx.macro_locals(node) {
        out.add(
            name,
            Variable,
            local.ty.as_ref().map_or("macro local", |r| r.name.as_str()),
            None,
        );
    }
    for name in ctx.template_locals() {
        out.add(name, Variable, "template local", None);
    }
}

// Constants, fields and top-level methods share source order.
fn declarations(
    ctx: &Ctx<'_>,
    owner: Option<&Receiver>,
    namespace: Option<&str>,
    in_macro: bool,
    out: &mut Candidates<'_>,
) {
    // A write such as `@name = nil` can come before the field's declaration.
    let mut writes = vec![];
    for (uri, d) in ctx.declarations() {
        if !(out.include)(uri, d) || d.owner().is_empty() && d.private && uri != ctx.uri {
            continue;
        }
        if constant(d) {
            let path = d.qualified();
            let (parent, leaf) = path.rsplit_once("::").unwrap_or(("", &path));
            let visible = if let Some(scope) = namespace {
                parent == scope
            } else {
                parent.is_empty()
                    || owner.is_some_and(|o| {
                        o.name == parent
                            || o.name
                                .strip_prefix(parent)
                                .is_some_and(|tail| tail.starts_with("::"))
                    })
            };
            if visible {
                let kind = match d.kind {
                    DeclarationKind::Module => Module,
                    DeclarationKind::Enum => Enum,
                    DeclarationKind::Constant => Constant,
                    DeclarationKind::EnumMember => EnumMember,
                    DeclarationKind::Struct => Struct,
                    _ => Class,
                };
                out.add(leaf, kind, &d.signature, d.documentation.as_deref());
            }
        } else if in_macro && d.macro_scope.is_none() {
            continue;
        } else if let Some(scope) = namespace {
            if scope.is_empty() && d.owner().is_empty() && d.callable() {
                out.method(ctx, d);
            }
        } else if d.kind == DeclarationKind::Field
            && owner.is_some_and(|r| !r.class && r.name == d.owner())
        {
            if d.lazy_field.is_some_and(|lazy| lazy.is_write()) {
                writes.push(d);
                continue;
            }
            out.add(&d.name, Field, &d.signature, d.documentation.as_deref());
        } else if d.callable() && d.owner().is_empty() && owner.is_some() {
            out.method(ctx, d);
        }
    }
    for d in writes {
        out.add(&d.name, Field, &d.signature, d.documentation.as_deref());
    }
}
