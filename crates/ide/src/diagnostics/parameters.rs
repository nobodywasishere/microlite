use super::{BTreeSet, Document, LIMIT, Node, Problem};

// Tree-sitter uses param_list for declarations, generic applications, blocks
// and function pointers. Only method and macro definitions share parse_param.
pub(super) fn check(doc: &Document, node: Node, issues: &mut Vec<Problem>) {
    match node.kind() {
        "method_def" | "abstract_method_def" | "macro_def" => {
            issues.extend(header_error(doc, node));
        }
        "forall" if !node.has_error() => type_variables(doc, node, issues),
        "generic_type" if !node.has_error() => {
            if let Some(list) = node.child_by_field_name("params") {
                type_variables(doc, list, issues);
            } else {
                issues.push(Problem::new(
                    node.byte_range(),
                    "invalid-type-parameter",
                    "Expected at least one type parameter",
                ));
            }
        }
        "param_list" if !node.has_error() => {
            if let Some(def) = node.parent()
                && matches!(
                    def.kind(),
                    "method_def" | "abstract_method_def" | "macro_def"
                )
            {
                issues.extend(parameter_error(doc, def, node));
            } else if node.parent().is_some_and(|n| n.kind() == "block")
                && let Some(extra) = repeated_block_splat(node)
            {
                issues.push(Problem::new(
                    extra.byte_range(),
                    "invalid-parameter",
                    "Only one splat parameter is allowed in a block",
                ));
            }
        }
        _ => {}
    }
}

// Nested destructuring groups share one param_list in the tree. Each
// pair of parentheses introduces an independent splat position.
fn repeated_block_splat(list: Node) -> Option<Node> {
    let mut seen = vec![false];
    for child in list.children(&mut list.walk()) {
        match child.kind() {
            "(" => seen.push(false),
            ")" => {
                seen.pop();
            }
            "splat_param" if std::mem::replace(seen.last_mut()?, true) => return Some(child),
            _ => {}
        }
    }
    None
}

fn header_error(doc: &Document, def: Node) -> Option<Problem> {
    let name = def.child_by_field_name("name")?;
    let text = doc.source(name);
    if matches!(text, "!" | "is_a?" | "as" | "as?" | "responds_to?" | "nil?") {
        return Some(Problem::new(
            name.byte_range(),
            "invalid-definition",
            format!("'{text}' is a pseudo-method and cannot be redefined"),
        ));
    }
    if def.kind() != "method_def" || def.has_error() {
        return None;
    }
    // The grammar includes the colon in the return type even when the
    // following space is missing. A symbol in the body has no type field.
    let colon = def.child_by_field_name("type")?;
    (colon.kind() == ":" && colon.next_sibling()?.start_byte() == colon.end_byte()).then(|| {
        Problem::new(
            colon.byte_range(),
            "invalid-definition",
            "Insert a space after ':' before the return type",
        )
    })
}

// Without a signature the grammar requires a separator after the name.
// Recovery can wrap the stray argument or the entire 'def f end' in ERROR.
pub(super) fn missing_separator(doc: &Document, error: Node) -> Option<Problem> {
    let (name, next) = if error.child(0).is_some_and(|n| n.kind() == "def") {
        // ERROR exposes field names by child index only.
        let i = error.child_count().checked_sub(2)?;
        let name = error.child(i)?;
        let next = error.child(i + 1)?;
        if error.field_name_for_child(i as u32) != Some("name") || next.kind() != "end" {
            return None;
        }
        (name, next)
    } else {
        let def = error.parent()?;
        if def.kind() != "method_def" {
            return None;
        }
        let name = def.child_by_field_name("name")?;
        if error.prev_sibling()? != name {
            return None;
        }
        (name, error.named_child(0).unwrap_or(error))
    };
    if !doc.text[name.end_byte()..next.start_byte()]
        .trim_matches([' ', '\t'])
        .is_empty()
    {
        return None;
    }
    Some(Problem::new(
        next.byte_range(),
        "invalid-definition",
        "Use parentheses for parameters or start the body after a newline or ';'",
    ))
}

fn type_variables(doc: &Document, list: Node, issues: &mut Vec<Problem>) {
    let mut seen = BTreeSet::new();
    let mut splat = false;
    for param in list
        .named_children(&mut list.walk())
        .filter(|p| !p.is_extra())
    {
        if issues.len() >= LIMIT {
            break;
        }
        let mut name = param;
        if param.kind() == "splat" {
            if splat {
                issues.push(Problem::new(
                    param.byte_range(),
                    "invalid-type-parameter",
                    "Only one splat type parameter is allowed",
                ));
                continue;
            }
            splat = true;
            let Some(inner) = param.named_child(0) else {
                continue;
            };
            name = inner;
        }
        let key = doc.source(name);
        if name.kind() != "constant" || key.contains("::") {
            issues.push(Problem::new(
                name.byte_range(),
                "invalid-type-parameter",
                "Expected a simple type parameter name",
            ));
        } else if !seen.insert(key) {
            issues.push(Problem::new(
                name.byte_range(),
                "duplicate-name",
                format!("Duplicate type parameter '{key}'"),
            ));
        }
    }
}

fn parameter_error(doc: &Document, def: Node, list: Node) -> Option<Problem> {
    let setter = def.kind() != "macro_def"
        && def
            .child_by_field_name("name")
            .is_some_and(|n| n.kind() == "identifier" && doc.source(n).ends_with('='));
    let mut defaulted = false;
    let mut splat = false;
    let mut bare = None;
    let mut keywords = false;

    let invalid =
        |param: Node, message| Problem::new(param.byte_range(), "invalid-parameter", message);
    // Once the order is invalid, later positions in this list are ambiguous.
    for (index, param) in list
        .named_children(&mut list.walk())
        .filter(|p| !p.is_extra())
        .enumerate()
    {
        let kind = param.kind();
        for field in ["extern_name", "name"] {
            if let Some(name) = param.child_by_field_name(field)
                && doc.source(name) == "_"
            {
                return Some(invalid(name, "Expected a parameter name instead of '_'"));
            }
        }
        if let Some(ty) = param
            .children_by_field_name("type", &mut param.walk())
            .find(|n| n.is_named())
        {
            if def.kind() == "macro_def" {
                return Some(invalid(
                    ty,
                    "A macro parameter cannot have a type restriction",
                ));
            }
            if ty.kind() == "splat_type" && kind == "param" {
                return Some(invalid(
                    ty,
                    "A positional parameter cannot have a splat type",
                ));
            }
        }
        if setter && (index > 0 || kind != "param") {
            return Some(invalid(
                param,
                "Setter methods accept at most one parameter and no block",
            ));
        }
        if keywords && kind != "block_param" {
            return Some(invalid(
                param,
                "Only a block parameter is allowed after a double splat",
            ));
        }
        match kind {
            "param" => {
                bare = None;
                let name = param.child_by_field_name("name")?;
                if let Some(alias) = param.child_by_field_name("extern_name")
                    && doc.source(alias) == doc.source(name).trim_start_matches('@')
                {
                    return Some(invalid(
                        name,
                        "The external name must differ from the internal name",
                    ));
                }
                if let Some(value) = param
                    .children_by_field_name("default", &mut param.walk())
                    .find(|n| n.is_named())
                {
                    if value.kind() == "type_declaration" {
                        return Some(invalid(
                            value,
                            "Place the type before the default value: name : Type = value",
                        ));
                    }
                    defaulted = true;
                } else if defaulted && !splat {
                    return Some(invalid(
                        name,
                        "Positional parameters after an optional parameter need a default value",
                    ));
                }
            }
            "splat_param" => {
                if splat {
                    return Some(invalid(param, "Only one splat parameter is allowed"));
                }
                splat = true;
                if param.child_by_field_name("name").is_none() {
                    bare = Some(param);
                }
            }
            "double_splat_param" => keywords = true,
            _ => {}
        }
    }
    bare.map(|marker| invalid(marker, "Expected a named parameter after bare '*'"))
}
