use super::*;

pub(super) fn definition_kind(p: &Projection) -> Option<Value> {
    Some(Id(p
        .node
        .kind()
        .strip_suffix("_def")?
        .trim_start_matches("c_")
        .into()))
}

pub(super) fn definition_name(p: &Projection) -> Option<Value> {
    let path = p.get("name")?;
    p.read(
        if matches!(p.args, [Bool(false)]) && path.kind() == "generic_type" {
            path.named_child(0)?
        } else {
            path
        },
    )
}

pub(super) fn type_variables(p: &Projection) -> Option<Value> {
    let vars = list(field(p.get("name")?, "params"));
    if p.name == "splat_index" {
        Some(
            vars.iter()
                .position(|n| n.kind() == "splat")
                .map_or(Nil, |i| Int(i as i64)),
        )
    } else {
        Some(Array(
            vars.iter()
                .map(|&n| Id(p.doc.source(n).trim_start_matches('*').into()))
                .collect(),
        ))
    }
}

pub(super) fn real_name(p: &Projection) -> Option<Value> {
    match p.get("real_name") {
        Some(n) => {
            let real = key_name(p.doc, n)?;
            Some(
                if p.class == "FunDef" && real == p.doc.source(p.get("name")?) {
                    Nop
                } else {
                    Str(real)
                },
            )
        }
        None => Some(Nop),
    }
}

pub(super) fn variadic(p: &Projection) -> Option<Value> {
    Some(Bool(p.get("params").is_some_and(|p| {
        p.children(&mut p.walk()).any(|c| c.kind() == "...")
    })))
}

pub(super) fn foreign_arguments(p: &Projection) -> Option<Value> {
    Some(Array(
        p.params()
            .into_iter()
            .map(|n| {
                if n.kind() == "fun_param" {
                    p.read(n)
                } else {
                    Some(Ast("Arg".into(), format!("_ : {}", p.doc.source(n))))
                }
            })
            .collect::<Option<_>>()?,
    ))
}

pub(super) fn special_argument(p: &Projection) -> Option<Value> {
    p.optional(p.params().into_iter().find(|param| {
        param.kind()
            == if p.name == "double_splat" {
                "double_splat_param"
            } else {
                "block_param"
            }
    }))
}

pub(super) fn free_vars(p: &Projection) -> Option<Value> {
    Some(Array(
        list(p.get("forall"))
            .into_iter()
            .map(|n| p.id(n))
            .collect::<Option<_>>()?,
    ))
}

pub(super) fn annotations(p: &Projection) -> Option<Value> {
    let mut all = Vec::new();
    for a in children(p.node)
        .into_iter()
        .filter(|n| n.kind() == "annotation")
    {
        let path = p.doc.source(a.named_child(0)?);
        if p.args.is_empty()
            || matches!(p.args, [Type(t)] if t.trim_start_matches("::") == path.trim_start_matches("::"))
        {
            all.push(p.read(a)?);
        }
    }
    Some(if p.name == "annotation" {
        all.pop().unwrap_or(Nil)
    } else {
        Array(all)
    })
}

pub(super) fn body(p: &Projection) -> Option<Value> {
    if p.get("rescue").is_none() && p.get("ensure").is_none() {
        return p.optional(p.get("body"));
    }
    let start = p
        .get("body")
        .or_else(|| p.get("rescue"))
        .or_else(|| p.get("ensure"))?
        .start_byte();
    Some(Ast(
        "ExceptionHandler".into(),
        format!("begin\n{}", &p.doc.text[start..p.node.end_byte()]),
    ))
}

pub(super) fn macro_body(p: &Projection) -> Option<Value> {
    // With parentheses the grammar includes the signature's
    // line break in the first literal. Crystal consumes it.
    let mut value = p.optional(p.get("body"))?;
    if let Ast(_, text) = &mut value
        && p.get("name")
            .is_some_and(|n| p.doc.text[n.end_byte()..].starts_with('('))
        && let Some(body) = text
            .strip_prefix("\r\n")
            .or_else(|| text.strip_prefix('\n'))
    {
        *text = body.to_owned();
    }
    Some(value)
}

pub(super) fn block_arguments(p: &Projection) -> Option<Value> {
    Some(Array(
        p.params()
            .into_iter()
            .map(|n| p.id(n.child_by_field_name("name")?))
            .collect::<Option<_>>()?,
    ))
}

pub(super) fn splat_index(p: &Projection) -> Option<Value> {
    Some(
        p.params()
            .iter()
            .position(|n| n.kind() == "splat_param")
            .map_or(Nil, |i| Int(i as i64)),
    )
}

pub(super) fn arguments(p: &Projection) -> Option<Value> {
    p.values(
        p.params()
            .into_iter()
            .filter(|n| matches!(n.kind(), "param" | "splat_param"))
            .collect(),
    )
}

pub(super) fn argument_name(p: &Projection) -> Option<Value> {
    let param = if p.name == "name" {
        p.get("extern_name").or_else(|| p.get("name"))
    } else {
        p.get("name")
    };
    Some(Id(param
        .map_or("", |n| p.doc.source(n))
        .trim_start_matches('@')
        .into()))
}
