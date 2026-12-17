use super::{BTreeSet, Document, LIMIT, Node, Problem};

// Tree-sitter uses param_list for declarations, generic applications, blocks
// and function pointers. Only method and macro definitions share parse_param.
pub(super) fn check(doc: &Document, node: Node, issues: &mut Vec<Problem>) {
    match node.kind() {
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
            }
        }
        _ => {}
    }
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
                if param.child_by_field_name("default").is_some() {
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
