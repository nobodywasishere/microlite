use super::*;

pub(super) fn inputs(p: &Projection) -> Option<Value> {
    p.values(
        children(p.node)
            .into_iter()
            .filter(|&n| Some(n) != p.get("return"))
            .collect(),
    )
}

pub(super) fn assembly_option(p: &Projection) -> Option<Value> {
    let option = if p.name == "can_throw?" {
        "unwind"
    } else {
        p.name.strip_suffix('?')?
    };
    Some(Bool(
        list(p.get("options"))
            .iter()
            .any(|&n| p.doc.source(n).trim_matches('"') == option),
    ))
}

pub(super) fn regex_source(p: &Projection) -> Option<Value> {
    let mut text = String::new();
    for n in children(p.node) {
        match n.kind() {
            "regex_modifier" => (),
            "interpolation" => {
                return Some(Ast("StringInterpolation".into(), p.raw.into()));
            }
            _ => text.push_str(p.doc.source(n)),
        }
    }
    Some(Str(text))
}

pub(super) fn interpolations(p: &Projection) -> Option<Value> {
    let mut parts = Vec::new();
    let strings = if p.node.kind() == "chained_string" {
        children(p.node)
    } else {
        vec![p.node]
    };
    for string in strings {
        for part in children(string) {
            parts.push(match part.kind() {
                "literal_content" => Str(p.doc.source(part).into()),
                "escape_sequence" => Str(escape(p.doc.source(part))?.into()),
                "interpolation" => p.read(part.named_child(0)?)?,
                "regex_modifier" => continue,
                _ => return None,
            });
        }
    }
    Some(Array(parts))
}

pub(super) fn variable(p: &Projection) -> Option<Value> {
    let var = p.get("var").or_else(|| p.get("lhs"))?;
    if var.kind() == "identifier" {
        p.id(var)
    } else {
        p.read(var)
    }
}

pub(super) fn targets(p: &Projection) -> Option<Value> {
    Some(Array(
        p.node
            .children_by_field_name("lhs", &mut p.node.walk())
            .map(|n| p.target(n))
            .collect::<Option<_>>()?,
    ))
}

pub(super) fn values(p: &Projection) -> Option<Value> {
    p.values(
        p.node
            .children_by_field_name("rhs", &mut p.node.walk())
            .collect(),
    )
}

pub(super) fn generic_name(p: &Projection) -> Option<Value> {
    match p.node.kind() {
        "pointer_type" => Some(Ast("Path".into(), "::Pointer".into())),
        "static_array_type" => Some(Ast("Path".into(), "::StaticArray".into())),
        "tuple_type" => Some(Ast("Path".into(), "::Tuple".into())),
        "named_tuple_type" => Some(Ast("Path".into(), "::NamedTuple".into())),
        _ => p.read(p.node.named_child(0)?),
    }
}

pub(super) fn type_arguments(p: &Projection) -> Option<Value> {
    let args = children(p.get("params").unwrap_or(p.node));
    if p.name == "type_vars" {
        p.values(
            args.into_iter()
                .filter(|a| a.kind() != "named_type")
                .collect(),
        )
    } else {
        let mut named = Vec::new();
        for arg in args.iter().filter(|a| a.kind() == "named_type") {
            named.push((p.id(arg.named_child(0)?)?, p.read(arg.named_child(1)?)?));
        }
        Some(if named.is_empty() {
            Nil
        } else {
            Pairs(named.into(), true)
        })
    }
}

pub(super) fn union_types(p: &Projection) -> Option<Value> {
    let mut types = children(p.node)
        .into_iter()
        .map(|n| p.read(n))
        .collect::<Option<Vec<_>>>()?;
    if matches!(p.node.kind(), "nilable_type" | "nilable_constant") {
        types.push(Ast("Path".into(), "::Nil".into()));
    }
    Some(Array(types))
}

pub(super) fn unary(p: &Projection) -> Option<Value> {
    p.read(
        children(p.node)
            .into_iter()
            .find(|n| n.kind() != "operator")?,
    )
}

pub(super) fn regex_options(p: &Projection) -> Option<Value> {
    let opts = children(p.node)
        .into_iter()
        .find(|n| n.kind() == "regex_modifier")
        .map_or("", |n| p.doc.source(n));
    Some(Array(
        ['i', 'm', 'x']
            .into_iter()
            .filter(|c| opts.contains(*c))
            .map(|c| Symbol(c.into()))
            .collect(),
    ))
}
