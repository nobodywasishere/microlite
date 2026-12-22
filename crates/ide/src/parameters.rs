use microlite_index::{ParameterKind, calls::Call};
use microlite_semantics::analysis::Ctx;
pub use microlite_semantics::parameters::{HintLabel, InlayHint};
pub struct Signature {
    pub label: String,
    pub documentation: Option<String>,
    pub parameters: Vec<String>,
    pub active_parameter: Option<usize>,
}

pub struct SignatureHelp {
    pub signatures: Vec<Signature>,
    pub active_signature: Option<usize>,
}

pub fn signature_help(ctx: &Ctx<'_>, byte: usize) -> Option<SignatureHelp> {
    let call = Call::at(ctx.doc, byte)?;
    if call.method.kind() == "operator" {
        return None;
    }

    let (signatures, active_signature) = ctx.signatures(call);
    (!signatures.is_empty()).then_some(SignatureHelp {
        signatures: signatures
            .into_iter()
            .map(|s| Signature {
                label: s.declaration.signature.clone(),
                documentation: ctx
                    .documentation(s.declaration)
                    .map(|docs| docs.into_owned()),
                parameters: s
                    .declaration
                    .parameters
                    .iter()
                    .map(|p| p.label.clone())
                    .collect(),
                active_parameter: s.active_parameter,
            })
            .collect(),
        active_signature,
    })
}

pub fn inlay_hints(ctx: &Ctx<'_>, start: usize, end: usize) -> Vec<InlayHint> {
    let mut hints = Vec::new();
    let mut cursor = ctx.doc.tree.walk();
    loop {
        if (ctx.cancelled)() {
            return vec![];
        }
        let node = cursor.node();
        if node.start_byte() < end && node.end_byte() > start {
            if node.is_named() && !node.is_missing() {
                ctx.type_hints_for(node, start, end, &mut hints);
            }
            if node.kind() == "argument_list"
                && !node.has_error()
                && let Some(call) = Call::from_list(ctx.doc, node, 0)
                && call.method.kind() != "operator"
                && call.args.iter().any(|arg| arg.name.is_none())
            {
                hints_for_call(ctx, &call, start, end, &mut hints);
            }
            if cursor.goto_first_child() {
                continue;
            }
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                // The outer call can contribute hints on both sides of a nested call.
                hints.sort_by_key(|h| (h.position.line, h.position.character));
                return hints;
            }
        }
    }
}

fn hints_for_call<'a>(
    ctx: &Ctx<'a>,
    call: &Call<'a>,
    start: usize,
    end: usize,
    hints: &mut Vec<InlayHint>,
) {
    // A lone string commonly labels the block that follows it.
    if call.block.is_some_and(|block| block.kind() == "block")
        && let [arg] = call.args.as_slice()
        && arg.node.kind() == "string"
    {
        return;
    }
    let matches: Vec<_> = ctx
        .candidate_targets(call.method, call.method.start_byte())
        .into_iter()
        .filter(|(_, d)| d.callable())
        .filter_map(|(_, d)| Some((d, call.mapping(d, true)?)))
        .collect();
    let Some((first, indices)) = matches.first() else {
        return;
    };
    for (i, arg) in call.args.iter().enumerate() {
        let byte = arg.node.start_byte();
        if !(start..end).contains(&byte) || arg.name.is_some() {
            continue;
        }
        let param = &first.parameters[indices[i]];
        if param.kind != ParameterKind::Positional
            || matches!(param.name.as_str(), "" | "_")
            || matches.iter().any(|(d, map)| {
                let p = &d.parameters[map[i]];
                p.kind != param.kind || p.name != param.name
            })
        {
            continue;
        }
        let expr = arg.node.child_by_field_name("method").unwrap_or(arg.node);
        if ctx.doc.source(expr).trim_start_matches('@') == param.name {
            continue;
        }
        hints.push(InlayHint {
            position: ctx.doc.span(arg.node).start,
            label: HintLabel::Parameter(param.name.clone()),
        });
    }
}
