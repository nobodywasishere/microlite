//! Keep only simple return paths. Resolve their members on the actual
//! receiver at query time, including overrides from other files.
use super::{Document, Node, Summary, literal_type};

#[derive(Debug, PartialEq, Eq)]
pub struct Exit {
    pub source: Source,
    pub discard_nil: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Source {
    Member(String),
    Index { member: String, optional: bool },
    Constant(String),
    Literal(&'static str),
}

pub(super) fn collect(doc: &Document, method: Node) -> Option<Summary> {
    let body = method.child_by_field_name("body")?;
    if body.has_error()
        || body.named_child_count() > 8
        || method.child_by_field_name("rescue").is_some()
    {
        return None;
    }
    // Reconstructing the receiver with self.class.new preserves its
    // concrete type even when the defining method is inherited.
    if method.child_by_field_name("class").is_none()
        && let Some(last) = body
            .named_children(&mut body.walk())
            .filter(|n| !n.is_extra())
            .last()
        && last.kind() == "call"
        && last
            .child_by_field_name("method")
            .is_some_and(|m| doc.source(m) == "new")
        && last
            .child_by_field_name("receiver")
            .is_some_and(|r| doc.source(r) == "self.class")
        && !doc.source(body).contains("return")
        && method.child_by_field_name("ensure").is_none()
    {
        return Some(Summary::Receiver);
    }
    let mut cursor = body.walk();
    let mut statements = body
        .named_children(&mut cursor)
        .filter(|n| !n.is_extra())
        .peekable();
    let mut exits = Vec::new();
    while let Some(stmt) = statements.next() {
        // Before the final expression accept only guards with an explicit
        // return. Other statements could rebind a name or return a value.
        let mut expr = stmt;
        if statements.peek().is_some() {
            if !matches!(
                stmt.kind(),
                "if" | "unless" | "modifier_if" | "modifier_unless"
            ) || stmt.child_by_field_name("else").is_some()
            {
                return None;
            }
            expr = stmt.child_by_field_name("then")?;
            if expr.kind() == "then" && expr.named_child_count() == 1 {
                expr = expr.named_child(0)?;
            }
            if expr.kind() != "return" {
                return None;
            }
        }
        if expr.kind() == "return" {
            let args = expr.named_child(0)?;
            if args.named_child_count() != 1 {
                return None;
            }
            expr = args.named_child(0)?;
        }
        collect_expr(doc, method, expr, false, &mut exits, 0)?;
    }
    (!exits.is_empty()).then(|| Summary::Paths(exits.into_boxed_slice()))
}

fn collect_expr(
    doc: &Document,
    method: Node,
    expr: Node,
    discard_nil: bool,
    out: &mut Vec<Exit>,
    depth: u8,
) -> Option<()> {
    if depth >= 8 || out.len() >= 8 {
        return None;
    }
    let member = |id: Node| {
        if !matches!(id.kind(), "identifier" | "instance_var") {
            return None;
        }
        let name = doc.source(id);
        if let Some(params) = method.child_by_field_name("params")
            && params.named_children(&mut params.walk()).any(|p| {
                p.child_by_field_name("name")
                    .is_some_and(|n| doc.source(n) == name)
            })
        {
            return None;
        }
        Some(name.to_owned())
    };
    let source = match expr.kind() {
        "or" => {
            let mut cursor = expr.walk();
            let mut terms = expr
                .named_children(&mut cursor)
                .filter(|n| !n.is_extra() && n.kind() != "operator");
            collect_expr(doc, method, terms.next()?, true, out, depth + 1)?;
            return collect_expr(doc, method, terms.next()?, discard_nil, out, depth + 1);
        }
        "constant" => Source::Constant(doc.source(expr).into()),
        "identifier" | "instance_var" => Source::Member(member(expr)?),
        "index_call" if !doc.source(expr).ends_with('?') => Source::Index {
            member: member(expr.child_by_field_name("receiver")?)?,
            optional: false,
        },
        "call" if doc.source(expr.child_by_field_name("method")?) == "try" => {
            let args = expr.child_by_field_name("arguments")?;
            let block = args.named_child(0)?;
            let call = block.named_child(0)?.named_child(0)?;
            if args.named_child_count() != 1
                || block.kind() != "block_argument"
                || call.kind() != "index_call"
                || call.child_by_field_name("receiver").is_some()
                || doc.source(call).ends_with('?')
            {
                return None;
            }
            Source::Index {
                member: member(expr.child_by_field_name("receiver")?)?,
                optional: true,
            }
        }
        _ => Source::Literal(literal_type(doc, expr)?),
    };
    out.push(Exit {
        source,
        discard_nil,
    });
    Some(())
}

pub(super) fn constant(doc: &Document, node: Node, owner: &str) -> Option<Summary> {
    let rhs = node.child_by_field_name("rhs")?;
    if let Some(ty) = literal_type(doc, rhs) {
        return Some(Summary::Named(ty.into()));
    }
    if !matches!(rhs.kind(), "call" | "identifier")
        || doc.source(rhs.child_by_field_name("method").unwrap_or(rhs)) != "new"
    {
        return None;
    }
    let class = match rhs.child_by_field_name("receiver") {
        Some(n) if n.kind() == "constant" => doc.source(n).to_owned(),
        None if !owner.is_empty() => format!("::{owner}"),
        _ => return None,
    };
    Some(Summary::ClassCall {
        owner: class,
        name: "new".into(),
    })
}
