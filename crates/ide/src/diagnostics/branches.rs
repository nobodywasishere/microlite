use super::{BTreeSet, Document, Node, Problem};

pub(super) fn check(doc: &Document, node: Node) -> Option<Problem> {
    let subject = node.child_by_field_name("cond");
    let arity = subject
        .filter(|s| s.kind() == "tuple")
        .map(tuple_size)
        .transpose();
    let arity = match arity {
        Ok(size) => size,
        Err(issue) => return Some(issue),
    };
    let mut seen = BTreeSet::new();
    for arm in node
        .named_children(&mut node.walk())
        .filter(|n| matches!(n.kind(), "when" | "in"))
    {
        for pattern in arm.children_by_field_name("cond", &mut arm.walk()) {
            if node.kind() == "select" {
                if constant(doc, pattern, 0) {
                    return Some(Problem::new(
                        pattern.byte_range(),
                        "invalid-select",
                        "Expected a call or assignment to a call in select",
                    ));
                }
                continue;
            }
            if subject.is_none() && pattern.kind() == "implicit_object_call" {
                return Some(Problem::new(
                    pattern.byte_range(),
                    "invalid-case",
                    "A leading '.' requires a case expression",
                ));
            }
            if let Some(expected) = arity
                && pattern.kind() == "tuple"
            {
                match tuple_size(pattern) {
                    Err(issue) => return Some(issue),
                    Ok(size) if size != expected => {
                        return Some(Problem::new(
                            pattern.byte_range(),
                            "invalid-case",
                            format!(
                                "Expected {expected} tuple elements in this branch, found {size}"
                            ),
                        ));
                    }
                    _ => {}
                }
            }
            if constant(doc, pattern, 0) && !seen.insert(doc.source(pattern)) {
                return Some(Problem::new(
                    pattern.byte_range(),
                    "duplicate-branch",
                    "Duplicate condition in case",
                ));
            }
        }
    }
    None
}

fn tuple_size(tuple: Node) -> Result<usize, Problem> {
    let mut count = 0;
    for item in tuple
        .named_children(&mut tuple.walk())
        .filter(|n| !n.is_extra())
    {
        if item.kind() == "splat" {
            return Err(Problem::new(
                item.byte_range(),
                "invalid-case",
                "A case tuple cannot contain a splat",
            ));
        }
        count += 1;
    }
    Ok(count)
}

// Repeated calls and interpolations can produce different values. Compare
// only identical spellings of constant patterns, without evaluating code.
fn constant(doc: &Document, pattern: Node, depth: u8) -> bool {
    use microlite_types::Limits;
    match pattern.kind() {
        "nil" | "true" | "false" | "integer" | "float" | "char" | "constant" => true,
        "string" | "symbol" | "regex" => !doc.source(pattern).contains("#{"),
        "array" | "tuple" | "range"
            if !Limits::reached(
                "CONSTANT_PATTERN_DEPTH",
                depth >= Limits::CONSTANT_PATTERN_DEPTH,
            ) =>
        {
            pattern
                .named_children(&mut pattern.walk())
                .all(|item| item.is_extra() || constant(doc, item, depth + 1))
        }
        _ => false,
    }
}
