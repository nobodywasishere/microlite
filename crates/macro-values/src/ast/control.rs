use super::*;

pub(super) fn variables(p: &Projection) -> Option<Value> {
    Some(Array(
        p.node
            .children_by_field_name("var", &mut p.node.walk())
            .map(|n| p.target(n))
            .collect::<Option<_>>()?,
    ))
}

pub(super) fn return_value(p: &Projection) -> Option<Value> {
    let mut args = list(p.named("argument_list"));
    match args.len() {
        0 => Some(Nop),
        1 => p.read(args.pop()?),
        _ => Some(Tuple(
            args.into_iter().map(|n| p.read(n)).collect::<Option<_>>()?,
        )),
    }
}

pub(super) fn condition(p: &Projection) -> Option<Value> {
    if p.node.kind() == "until" {
        Some(Ast(
            "Not".into(),
            format!("!({})", p.doc.source(p.get("cond")?)),
        ))
    } else {
        p.optional(p.get("cond"))
    }
}

pub(super) fn branches(p: &Projection) -> Option<Value> {
    p.values(
        children(p.node)
            .into_iter()
            .filter(|n| matches!(n.kind(), "when" | "in"))
            .collect(),
    )
}

pub(super) fn exception_body(p: &Projection) -> Option<Value> {
    if p.node.kind().starts_with("modifier_") {
        p.read(p.node.named_child(0)?)
    } else {
        p.body(p.node)
    }
}

pub(super) fn rescues(p: &Projection) -> Option<Value> {
    if p.node.kind() == "modifier_rescue" {
        Some(Array(vec![Ast(
            "Rescue".into(),
            format!("rescue\n{}", p.doc.source(p.get("rescue")?)),
        )]))
    } else {
        let rescues: Vec<_> = p
            .node
            .children_by_field_name("rescue", &mut p.node.walk())
            .collect();
        if rescues.is_empty() {
            Some(Nil)
        } else {
            p.values(rescues)
        }
    }
}

pub(super) fn ensure(p: &Projection) -> Option<Value> {
    if p.node.kind() == "modifier_ensure" {
        p.optional(p.get("ensure"))
    } else {
        p.optional(p.get("ensure").and_then(|n| field(n, "body")))
    }
}

pub(super) fn rescue_types(p: &Projection) -> Option<Value> {
    match p.get("type") {
        Some(t) if t.kind() == "union_type" => p.values(children(t)),
        Some(t) => Some(Array(vec![p.read(t)?])),
        None => Some(Nil),
    }
}

pub(super) fn branch(p: &Projection) -> Option<Value> {
    if p.node.kind() == "macro_begin" {
        match p.name {
            "cond" => return Some(Bool(true)),
            "then" => return p.body(p.node),
            _ => (),
        }
    }
    let arm = if matches!(p.node.kind(), "unless" | "modifier_unless" | "macro_unless") {
        match p.name {
            "then" => "else",
            "else" => "then",
            _ => p.name,
        }
    } else {
        p.name
    };
    match p.get(arm) {
        Some(n) if matches!(n.kind(), "else" | "macro_else") => p.body(n),
        Some(n) if n.kind() == "elsif" => Some(Ast(
            "If".into(),
            format!("if{}\nend", p.doc.source(n).strip_prefix("elsif")?),
        )),
        Some(n) if n.kind() == "macro_elsif" => Some(Ast(
            "MacroIf".into(),
            format!("{}{{% end %}}", p.doc.source(n).replacen("elsif", "if", 1)),
        )),
        branch => p.optional(branch),
    }
}
