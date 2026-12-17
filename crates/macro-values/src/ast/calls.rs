use super::*;

pub(super) fn receiver_or_self(p: &Projection) -> Option<Value> {
    p.get("receiver")
        .map_or_else(|| Some(Ast("Var".into(), "self".into())), |n| p.read(n))
}

pub(super) fn is_a(p: &Projection) -> Option<Value> {
    if p.doc.source(p.get("method")?) == "nil?" {
        Some(Ast("Path".into(), "::Nil".into()))
    } else {
        p.read(p.first_arg()?)
    }
}

pub(super) fn receiver(p: &Projection) -> Option<Value> {
    if p.node.kind() == "implicit_object_call" && p.get("receiver").is_none() {
        Some(Ast("ImplicitObj".into(), String::new()))
    } else {
        p.optional(field(p.call, "receiver"))
    }
}

pub(super) fn name(p: &Projection) -> Option<Value> {
    if p.call != p.node {
        if p.call.kind() == "index_call" {
            Some(Id("[]=".into()))
        } else {
            Some(Id(format!("{}=", p.doc.source(field(p.call, "method")?))))
        }
    } else {
        match p.node.kind() {
            "index_call" => Some(Id(if p.raw.ends_with('?') { "[]?" } else { "[]" }.into())),
            "identifier" => p.id(p.node),
            _ => Some(Id(p
                .doc
                .source(p.get("method")?)
                .trim_start_matches('.')
                .into())),
        }
    }
}

pub(super) fn block(p: &Projection) -> Option<Value> {
    if p.get("block").is_some() {
        return p.optional(field(p.call, "block"));
    }
    let shorthand = list(p.get("arguments"))
        .into_iter()
        .find(|n| n.kind() == "block_argument")
        .and_then(|n| n.named_child(0))
        .filter(|n| n.kind() == "implicit_object_call");
    Some(shorthand.map_or(Nop, |n| {
        Ast(
            "Block".into(),
            format!("{{ |__arg0| __arg0{} }}", p.doc.source(n)),
        )
    }))
}

pub(super) fn arguments(p: &Projection) -> Option<Value> {
    let mut args = list(field(p.call, "arguments"));
    if p.call != p.node && p.name == "args" {
        args.push(p.get("rhs")?);
    }
    if p.name == "block_arg" {
        return p.optional(
            args.iter()
                .find(|n| n.kind() == "block_argument")
                .and_then(|n| n.named_child(0))
                .filter(|n| n.kind() != "implicit_object_call"),
        );
    }
    args.retain(|n| {
        n.kind() != "block_argument" && (n.kind() == "named_expr") == (p.name == "named_args")
    });
    if p.name == "named_args" && args.is_empty() {
        Some(Nop)
    } else if matches!(p.value, GeneratedCall(..)) {
        Some(Array(
            args.into_iter()
                .map(|arg| {
                    let text = p.doc.source(arg).to_owned();
                    if p.name == "args" {
                        Id(text)
                    } else {
                        GeneratedNamed(text)
                    }
                })
                .collect(),
        ))
    } else {
        p.values(args)
    }
}

pub(super) fn named_value(p: &Projection) -> Option<Value> {
    if matches!(p.value, GeneratedNamed(_)) {
        p.id(p.node.named_child(1)?)
    } else {
        p.read(p.node.named_child(1)?)
    }
}
