use microlite_index::Declaration;
use microlite_index::DeclarationKind;
use microlite_semantics::analysis::{Ctx, hints::parameter};
use microlite_syntax::document::Span;
use std::borrow::Cow;
use tree_sitter::Node;

pub struct Hover {
    pub range: Span,
    pub content: String,
    pub documentation: Option<String>,
}

pub fn hover(ctx: &Ctx<'_>, byte: usize) -> Option<Hover> {
    let node = ctx.token(byte)?;
    if node.is_missing() || microlite_syntax::in_text(node) {
        return None;
    }
    let name = if node.kind() == "yield" {
        "yield"
    } else {
        ctx.doc.source(node)
    };
    let value = |expr| format!("{name} : {}", ctx.type_label(ctx.receiver(expr, 0)));
    let mut docs = None;
    let content = if let Some(ty) = ctx.macro_local_type(node) {
        format!("{name} : {ty}")
    } else if node.kind() == "operator"
        && let Some(expr) = node.parent()
        && matches!(expr.kind(), "not" | "and" | "or" | "op_assign" | "range")
    {
        // These operators are part of the expression syntax. The value
        // belongs to the expression, but the hover range stays on the token.
        value(expr)
    } else if ctx.type_variable(node) {
        format!("{name} : {}", ctx.type_label(None))
    } else if let Some(parent) = node
        .parent()
        .filter(|n| n.kind() == "named_expr" && n.child_by_field_name("name") == Some(node))
    {
        value(parent.named_child(1)?)
    } else if let Some(param) = node
        .parent()
        .filter(|n| n.child_by_field_name("extern_name") == Some(node))
    {
        value(param.child_by_field_name("name")?)
    } else if matches!(
        node.kind(),
        "instance_var" | "class_var" | "pseudo_constant" | "yield" | "self"
    ) || ctx.local_value(node)
    {
        let ty = if ctx.is_write(node) {
            ctx.assigned_type(node)
        } else {
            ctx.receiver(node, 0)
        };
        let example = ty.as_ref().and_then(|t| ctx.field_specialization(node, t));
        let unknown = ty.as_ref().is_none_or(|t| t.name.is_unknown());
        let mut label = format!("{name} : {}", ctx.type_label(ty));
        if let Some((owner, result)) = example {
            label.push_str(&format!("\n\n# In {owner}\n{name} : {result}"));
        } else if unknown
            && node.kind() == "identifier"
            && let Some(arg) = ctx.private_argument_example(node)
        {
            label.push_str(&format!(
                "\n\n# At calls in this file\n{name} : {}",
                ctx.type_label(Some(arg))
            ));
        }
        label
    } else if let Some(def) = node.parent().filter(|n| {
        matches!(n.kind(), "method_def" | "abstract_method_def")
            && n.child_by_field_name("name") == Some(node)
    }) && let Some(method) = ctx.declared_method(node)
    {
        docs = documentation(ctx, method);
        signature(ctx, method, node, Some(def))
    } else {
        let targets = ctx.navigation_targets(node, byte);
        docs = targets.iter().find_map(|(_, d)| documentation(ctx, d));
        if targets.is_empty()
            // With no declaration, .new only guesses the receiver's instance
            // type. That also happens for private or unavailable constructors.
            && name != "new"
            && let Some(call) = node
                .parent()
                .filter(|n| n.child_by_field_name("method") == Some(node))
            && let Some(ty) = ctx.receiver(call, 0)
        {
            // Language operations such as casts have results without declarations.
            let name = if call.kind() == "index_call" {
                if ctx.doc.source(call).ends_with('?') {
                    "[]?"
                } else {
                    "[]"
                }
            } else {
                name
            };
            format!("{name} : {}", ctx.type_label(Some(ty)))
        } else if let [(uri, method)] = targets.as_slice() {
            let mut text = signature(ctx, method, node, None);
            // A signature from another file can refer to names outside
            // the caller's namespace. Keep it and show the resolved type.
            let call = node
                .parent()
                .filter(|p| p.child_by_field_name("method") == Some(node))
                .unwrap_or(node);
            if node.kind() == "identifier" && (name == "new" || method.callable()) {
                if call.child_by_field_name("receiver").is_none()
                    && let Some((owner, result)) = ctx.return_specialization(call, method)
                {
                    text.push_str(&format!("\n\n# In {owner}\n{name} : {result}"));
                } else if (name == "new" || method.return_slot.is_none())
                    && (*uri != ctx.uri || method.is_abstract())
                    && let Some(ty) = ctx.receiver(call, 0)
                    && !ty.name.has_unknown_arm()
                    && ty.name.contains("::")
                {
                    let label = ctx.type_label(Some(ty));
                    if !text.ends_with(&format!(" : {label}"))
                        && !text.ends_with(&format!(" : ::{label}"))
                    {
                        text.push_str(&format!("\n{name} : {label}"));
                    }
                }
            }
            text
        } else {
            // Reopenings and union members can share a signature but have distinct locations.
            let mut seen = std::collections::BTreeSet::new();
            targets
                .iter()
                .map(|(_, d)| d.signature.as_str())
                .filter(|signature| seen.insert(*signature))
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    if content.is_empty() {
        return None;
    }
    let range = if node.kind() == "constant" {
        let path = ctx.path_at(node, byte);
        let end = node.start_byte() + path.len();
        let leaf = path.rsplit("::").next().unwrap();
        ctx.doc.byte_span(end - leaf.len(), end)
    } else if node.kind() == "yield" {
        ctx.doc
            .byte_span(node.start_byte(), node.start_byte() + name.len())
    } else {
        ctx.doc.span(node)
    };
    Some(Hover {
        range,
        content,
        documentation: docs.map(Cow::into_owned),
    })
}

fn documentation<'d>(ctx: &Ctx<'_>, d: &'d Declaration) -> Option<Cow<'d, str>> {
    let docs = ctx.documentation(d);
    let Some(notice) = d.annotations().and_then(deprecation) else {
        return docs;
    };
    Some(match docs {
        Some(docs) => format!("{notice}\n\n{docs}").into(),
        None => notice.into(),
    })
}

// Annotations keep their source text, such as @[Deprecated("Use `run`")].
fn deprecation(annotations: &str) -> Option<String> {
    let (_, rest) = annotations
        .split_once("@[Deprecated")
        .or_else(|| annotations.split_once("@[::Deprecated"))?;
    if !rest.starts_with(['(', ']', ' ']) {
        return None;
    }
    let mut message = String::new();
    if let Some(text) = rest.trim_start().strip_prefix('(')
        && let Some(text) = text.trim_start().strip_prefix('"')
    {
        let mut chars = text.chars();
        while let Some(c) = chars.next().filter(|&c| c != '"') {
            message.extend(if c == '\\' { chars.next() } else { Some(c) });
        }
    }
    Some(if message.is_empty() {
        "**Deprecated**".into()
    } else {
        format!("**Deprecated:** {message}")
    })
}

fn signature<'a>(
    ctx: &Ctx<'a>,
    method: &Declaration,
    name: Node<'a>,
    definition: Option<Node<'a>>,
) -> String {
    let mut signature = method.signature.clone();
    if let Some(slot) = method.return_slot {
        let ty = if let Some(def) = definition {
            ctx.hint_type(def)
        } else if method.name == "initialize" && ctx.doc.source(name) == "new" {
            // .new can navigate to initialize, whose return is ignored.
            None
        } else {
            let call = name
                .parent()
                .filter(|p| p.child_by_field_name("method") == Some(name))
                .unwrap_or(name);
            ctx.receiver(call, 0)
        };
        if ty.is_some() || method.kind == DeclarationKind::Constant {
            let slot = slot as usize;
            let mut label = format!(" : {}", ctx.type_label(ty));
            if method.kind == DeclarationKind::Constant
                && signature[slot..].trim_start().starts_with('=')
            {
                let tail = signature[slot..].trim_start();
                let end = signature.len() - tail.len();
                label.push(' ');
                signature.replace_range(slot..end, &label);
            } else {
                signature.insert_str(slot, &label);
            }
        }
    }
    // Only a declaration has the original parameter syntax. Insert
    // right to left so defaults, labels and UTF-8 offsets stay intact.
    if let Some(params) = definition.and_then(|def| def.child_by_field_name("params")) {
        let mut labels = Vec::new();
        for param in params.named_children(&mut params.walk()) {
            if parameter(param.kind())
                && param.child_by_field_name("type").is_none()
                && let Some(id) = param.child_by_field_name("name")
                && ctx.doc.source(id) != "_"
                && let Some(offset) = id.end_byte().checked_sub(method.start)
                && method.signature.is_char_boundary(offset)
                && let Some(ty) = ctx.hint_type(param)
            {
                labels.push((offset, ctx.type_label(Some(ty))));
            }
        }
        for (offset, label) in labels.into_iter().rev() {
            signature.insert_str(offset, &format!(" : {label}"));
        }
    }
    signature
}
