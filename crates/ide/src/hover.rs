use microlite_index::Declaration;
use microlite_semantics::analysis::{Analysis, hints::parameter};
use microlite_syntax::document::Span;
use tree_sitter::Node;

pub struct Hover<'a> {
    pub range: Span,
    pub content: String,
    pub documentation: Option<&'a str>,
}

pub fn hover<'a>(ctx: &'a Analysis<'_>, byte: usize) -> Option<Hover<'a>> {
    let node = ctx.token(byte)?;
    let mut docs = None;
    let content = if let Some(ty) = ctx.macro_local_type(node) {
        format!("{} : {ty}", ctx.doc.source(node))
    } else if matches!(node.kind(), "instance_var" | "class_var" | "yield")
        && let Some(ty) = ctx.receiver(node, 0)
    {
        format!("{} : {}", ctx.doc.source(node), ctx.type_label(Some(ty)))
    } else if ctx.local_value(node) {
        let recv = ctx.receiver(node, 0)?;
        format!("{} : {}", ctx.doc.source(node), ctx.type_label(Some(recv)))
    } else if let Some(def) = node.parent().filter(|n| {
        matches!(n.kind(), "method_def" | "abstract_method_def")
            && n.child_by_field_name("name") == Some(node)
    }) && let Some(method) = ctx.declared_method(node)
    {
        docs = method.documentation.as_deref();
        signature(ctx, method, node, Some(def))
    } else {
        let targets = ctx.navigation_targets(node, byte);
        docs = targets.iter().find_map(|(_, d)| d.documentation.as_deref());
        if let [(_, method)] = targets.as_slice() {
            signature(ctx, method, node, None)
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
    } else {
        ctx.doc.span(node)
    };
    Some(Hover {
        range,
        content,
        documentation: docs,
    })
}

fn signature<'a>(
    ctx: &Analysis<'a>,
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
        if let Some(ty) = ty {
            signature.insert_str(slot as usize, &format!(" : {}", ctx.type_label(Some(ty))));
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
