//! Keep only simple return paths. Resolve their members on the actual
//! receiver at query time, including overrides from other files.
use super::{Document, Interner, Limits, Node, Summary, TypeRef, literal_type};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub source: Source,
    pub discard_nil: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Unknown,
    Member(String),
    Call {
        member: String,
        arity: usize,
        name: String,
        guarded: bool,
        block: bool,
    },
    Index {
        member: String,
        arity: usize,
        guarded: bool,
        optional: bool,
    },
    Constant(TypeRef),
    Literal(TypeRef),
}

// The limit on evaluating inputs need not discard any of the labels.
// Unknown arguments have a slot but no stored expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arguments {
    pub labels: Box<[Option<String>]>,
    pub inputs: Box<[(usize, Summary)]>,
}

// Keep the labels and symbolic inputs in source order. A dynamic splat
// leaves the layout open, while an unknown value still occupies a slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallShape {
    pub block: bool,
    pub args: Option<Arguments>,
}

impl CallShape {
    pub(super) fn new<'a>(
        doc: &'a Document,
        expr: Node<'a>,
        input: impl Fn(Node<'a>) -> Summary,
    ) -> Option<Self> {
        let mut call = super::calls::Call::from_expr(doc, expr)?;
        let args = call.expand_splats(doc).map(|()| {
            let labels = call
                .args
                .iter()
                .map(|a| a.name.map(str::to_owned))
                .collect();
            let mut inputs = Vec::new();
            for (i, arg) in call.args.iter().enumerate() {
                if Limits::reached("INDEX_SEND_ARGS", i == Limits::INDEX_SEND_ARGS) {
                    break;
                }
                let value = input(arg.value());
                if value != Summary::Unknown {
                    inputs.push((i, value));
                }
            }
            Arguments {
                labels,
                inputs: inputs.into_boxed_slice(),
            }
        });
        Some(Self {
            block: call.block.is_some(),
            args,
        })
    }
}

pub(super) fn constructor<'a>(
    doc: &'a Document,
    expr: Node<'a>,
    input: impl Fn(Node<'a>) -> Summary,
) -> Option<CallShape> {
    let name = match expr.kind() {
        "macro_if" | "macro_unless" => {
            let yes = expr.child_by_field_name("then")?;
            let no = expr
                .child_by_field_name("else")?
                .child_by_field_name("body")?;
            let first = static_constructor(doc.source(yes))?;
            return (first == static_constructor(doc.source(no))?).then_some(first);
        }
        "identifier" => expr,
        "call"
            if expr
                .child_by_field_name("receiver")
                .is_none_or(|n| n.kind() == "self") =>
        {
            expr.child_by_field_name("method")?
        }
        _ => return None,
    };
    if doc.source(name) != "new" || name.prev_sibling().is_some_and(|s| s.kind() == "::") {
        return None;
    }
    CallShape::new(doc, expr, input)
}

// A version or platform check can wrap two equivalent constructor calls.
// Only reparse one ordinary call per complete, interpolation-free branch.
fn static_constructor(text: &str) -> Option<CallShape> {
    let text = text.trim();
    if text.len() > Limits::INDEX_CONSTRUCTOR_BYTES {
        Limits::hit("INDEX_CONSTRUCTOR_BYTES");
        return None;
    }
    if !text.contains("new") || text.contains("{{") || text.contains("{%") {
        return None;
    }
    let branch = Document::new(&mut crate::parser(), text.to_owned(), 0);
    let node = branch.tree.root_node();
    if node.has_error() || !branch.recovered_dots.is_empty() || node.named_child_count() != 1 {
        return None;
    }
    let expr = node.named_child(0).filter(|n| n.kind() == "call")?;
    constructor(&branch, expr, |_| Summary::Unknown)
}

// A sole forwarding call can reuse the caller's argument list, even when
// the wrapper came from a macro and its syntax tree has been discarded.
pub(super) fn forward(doc: &Document, method: Node, expr: Node) -> Option<Summary> {
    let recv = expr.child_by_field_name("receiver")?;
    if expr.kind() != "call"
        || !matches!(recv.kind(), "identifier" | "instance_var" | "class_var")
        || method.child_by_field_name("ensure").is_some()
        || method.has_error()
    {
        return None;
    }
    let member = doc.source(recv);
    let params = method.child_by_field_name("params")?;
    let args = expr.child_by_field_name("arguments")?;
    let count = params.named_child_count();
    if count == 0 || args.named_child_count() != count {
        return None;
    }
    if count > Limits::INDEX_FORWARD_ARGS {
        Limits::hit("INDEX_FORWARD_ARGS");
        return None;
    }
    for i in 0..count {
        if forwarded_id(doc, params.named_child(i)?, args.named_child(i)?)? == member {
            return None; // A parameter shadows the apparent getter.
        }
    }
    if let Some(block) = expr.child_by_field_name("block") {
        // Only a transparent |*args| yield *args passes all block inputs
        // and the caller's block result through unchanged.
        if block.child_by_field_name("rescue").is_some()
            || block.child_by_field_name("ensure").is_some()
        {
            return None;
        }
        let param = single(block.child_by_field_name("params")?)?;
        let body = single(block.child_by_field_name("body")?)?;
        let values = single(body)?;
        if param.kind() != "splat_param"
            || body.kind() != "yield"
            || values.kind() != "argument_list"
        {
            return None;
        }
        forwarded_id(doc, param, single(values)?)?;
    }
    Some(Summary::Forward {
        member: member.into(),
        name: doc.source(expr.child_by_field_name("method")?).into(),
    })
}

fn forwarded_id<'a>(doc: &'a Document, param: Node, arg: Node) -> Option<&'a str> {
    if !matches!(
        (param.kind(), arg.kind()),
        ("splat_param", "splat")
            | ("double_splat_param", "double_splat")
            | ("block_param", "block_argument")
    ) {
        return None;
    }
    let id = param.child_by_field_name("name")?;
    let value = single(arg)?;
    (id.kind() == "identifier"
        && value.kind() == "identifier"
        && doc.source(id) == doc.source(value))
    .then(|| doc.source(id))
}

fn single(node: Node) -> Option<Node> {
    (node.named_child_count() == 1).then(|| node.named_child(0))?
}

pub(super) fn collect(
    types: &Interner,
    doc: &Document,
    method: Node,
    expr: Node,
) -> Option<Summary> {
    paths(types, doc, method, expr, false)
}

fn paths(
    types: &Interner,
    doc: &Document,
    method: Node,
    expr: Node,
    discard_nil: bool,
) -> Option<Summary> {
    let mut exits = Vec::new();
    collect_expr(types, doc, method, expr, discard_nil, &mut exits, 0)?;
    Some(Summary::Paths(exits.into_boxed_slice()))
}

// A guarded early return reads the local at the guard, not at the end
// of the method. Only a single, unambiguous write can stand in for it.
pub(super) fn guarded_local(
    types: &Interner,
    doc: &Document,
    method: Node,
    expr: Node,
) -> Option<Summary> {
    let ret = expr.parent()?.parent()?;
    let guard = ret.parent()?;
    if ret.kind() != "return"
        || guard.kind() != "modifier_if"
        || guard.child_by_field_name("then")? != ret
        || doc.source(guard.child_by_field_name("cond")?) != doc.source(expr)
    {
        return None;
    }
    let mut budget = Limits::INDEX_WRITE_STEPS;
    let writes = super::conditions::writes_before(
        doc,
        method.child_by_field_name("body")?,
        expr,
        &mut budget,
    )?;
    let [Some(id)] = writes.as_slice() else {
        return None;
    };
    let assignment = id.parent()?;
    if assignment.kind() != "assign" || assignment.named_child_count() != 2 {
        return None;
    }
    paths(
        types,
        doc,
        method,
        assignment.child_by_field_name("rhs")?,
        true,
    )
}

// Follow one local alias of a field. A parameter, shadowing block or
// competing write must not turn into a same-named getter.
fn call_receiver<'a>(doc: &Document, method: Node<'a>, recv: Node<'a>) -> Option<(Node<'a>, bool)> {
    if recv.kind() != "identifier" {
        return Some((recv, false));
    }
    let body = method.child_by_field_name("body")?;
    let mut budget = Limits::INDEX_WRITE_STEPS;
    let writes = super::conditions::writes_before(doc, body, recv, &mut budget)?;
    let id = match writes.as_slice() {
        [None] => return Some((recv, false)),
        [Some(id)] => id,
        _ => return None,
    };
    let assignment = id.parent()?;
    let field = assignment.child_by_field_name("rhs")?;
    if !matches!(field.kind(), "instance_var" | "class_var")
        || assignment
            .named_children(&mut assignment.walk())
            .filter(|n| !n.is_extra())
            .count()
            != 2
    {
        return None;
    }
    let guard = assignment.parent()?;
    let guarded = matches!(guard.kind(), "if" | "elsif" | "conditional" | "modifier_if")
        && guard.child_by_field_name("cond") == Some(assignment)
        && guard
            .child_by_field_name("then")
            .is_some_and(|then| then.byte_range().contains(&recv.start_byte()));
    Some((field, guarded))
}

fn collect_expr(
    types: &Interner,
    doc: &Document,
    method: Node,
    expr: Node,
    discard_nil: bool,
    out: &mut Vec<Exit>,
    depth: u8,
) -> Option<()> {
    if depth >= Limits::INDEX_FALLBACK_DEPTH {
        Limits::hit("INDEX_FALLBACK_DEPTH");
        return None;
    }
    if out.len() >= Limits::INDEX_ALTERNATIVES {
        Limits::hit("INDEX_ALTERNATIVES");
        return None;
    }
    if expr.kind() == "or" {
        let mut cursor = expr.walk();
        let mut terms = expr
            .named_children(&mut cursor)
            .filter(|n| !n.is_extra() && n.kind() != "operator");
        collect_expr(types, doc, method, terms.next()?, true, out, depth + 1)?;
        return collect_expr(
            types,
            doc,
            method,
            terms.next()?,
            discard_nil,
            out,
            depth + 1,
        );
    }
    // A fallback we cannot summarize still leaves the other operands
    // available for dispatch. Keep its uncertainty in the result.
    let source = match source(types, doc, method, expr) {
        Some(source) => source,
        None if depth > 0 => Source::Unknown,
        None => return None,
    };
    out.push(Exit {
        source,
        discard_nil,
    });
    Some(())
}

// Retain just enough of a call to distinguish positional overloads.
// A break in the block can supply a different result.
pub(super) fn projection_shape(doc: &Document, expr: Node) -> Option<(usize, bool)> {
    let block = expr.child_by_field_name("block");
    if let Some(node) = block
        && doc.source(node).contains("break")
        && !super::flow::Flow::expression(doc, node)?.breaks.is_empty()
    {
        return None;
    }
    let mut count = 0;
    let mut has_block = block.is_some();
    if let Some(args) = expr.child_by_field_name("arguments") {
        for arg in args
            .named_children(&mut args.walk())
            .filter(|n| !n.is_extra())
        {
            match arg.kind() {
                "block_argument" if !has_block => has_block = true,
                "named_expr" | "splat" | "double_splat" | "block_argument" => return None,
                _ => count += 1,
            }
        }
    }
    Some((count, has_block))
}

pub(super) fn member_name(doc: &Document, method: Node, id: Node) -> Option<String> {
    if !matches!(id.kind(), "identifier" | "instance_var" | "class_var") {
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
    let mut budget = Limits::INDEX_WRITE_STEPS;
    if id.kind() == "identifier"
        && super::conditions::writes_before(
            doc,
            method.child_by_field_name("body")?,
            id,
            &mut budget,
        )?
        .as_slice()
            != [None]
    {
        return None;
    }
    Some(name.to_owned())
}

fn source(types: &Interner, doc: &Document, method: Node, expr: Node) -> Option<Source> {
    let member = |id| member_name(doc, method, id);
    let indexed = |index: Node, guarded| {
        let (arity, false) = projection_shape(doc, index)? else {
            return None;
        };
        Some(Source::Index {
            member: member(expr.child_by_field_name("receiver")?)?,
            arity,
            guarded,
            optional: doc.source(index).ends_with('?'),
        })
    };
    Some(match expr.kind() {
        "constant" => Source::Constant(types.typed(doc.source(expr))),
        "identifier" | "instance_var" | "class_var" => Source::Member(member(expr)?),
        "index_call" => indexed(expr, false)?,
        "call" if doc.source(expr.child_by_field_name("method")?) == "try" => {
            // @items.try &.[key]? guards the receiver and sends []?.
            let block = single(expr.child_by_field_name("arguments")?)?;
            let call = single(single(block)?)?;
            if block.kind() != "block_argument"
                || call.kind() != "index_call"
                || call.child_by_field_name("receiver").is_some()
            {
                return None;
            }
            indexed(call, true)?
        }
        "call" => {
            let (0, block) = projection_shape(doc, expr)? else {
                return None;
            };
            let accessor = expr
                .child_by_field_name("method")
                .filter(|n| n.kind() == "identifier")?;
            let (recv, guarded) =
                call_receiver(doc, method, expr.child_by_field_name("receiver")?)?;
            // A receiver such as find(key) can dispatch on self after the
            // document closes. Require agreement across all positional matches.
            let (recv, arity) = if recv.kind() == "call" {
                let id = recv.child_by_field_name("method")?;
                let (arity, false) = projection_shape(doc, recv)? else {
                    return None;
                };
                if arity > Limits::INDEX_RECEIVER_ARGS {
                    Limits::hit("INDEX_RECEIVER_ARGS");
                    return None;
                }
                if recv
                    .child_by_field_name("receiver")
                    .is_some_and(|n| n.kind() != "self")
                    || id.prev_sibling().is_some_and(|n| n.kind() == "::")
                    || doc.source(id) == doc.source(method.child_by_field_name("name")?)
                {
                    return None;
                }
                (id, arity)
            } else {
                (recv, 0)
            };
            Source::Call {
                member: member(recv)?,
                arity,
                name: doc.source(accessor).into(),
                guarded,
                block,
            }
        }
        _ => Source::Literal(literal_type(types, doc, expr)?),
    })
}

pub(super) fn constant(
    paths: &Interner,
    doc: &Document,
    node: Node,
    owner: &str,
) -> Option<Summary> {
    constant_value(paths, doc, node.child_by_field_name("rhs")?, owner, 0)
}

fn constant_value(
    paths: &Interner,
    doc: &Document,
    rhs: Node,
    owner: &str,
    depth: u8,
) -> Option<Summary> {
    if depth > Limits::INDEX_CONSTANT_DEPTH {
        Limits::hit("INDEX_CONSTANT_DEPTH");
        return None;
    }
    // Collection elements may depend on lexical names and other constants.
    // Leave these for expression inference instead of freezing partial types
    // (e.g. Array(_) or a bare Tuple) into the index.
    if matches!(
        rhs.kind(),
        "tuple" | "named_tuple" | "array" | "hash" | "range"
    ) {
        return None;
    }
    if let Some(ty) = literal_type(paths, doc, rhs) {
        return Some(Summary::Named(ty));
    }
    if !matches!(rhs.kind(), "call" | "identifier") {
        return None;
    }
    // Reuse method return summaries so a closed file keeps the chain of
    // factory calls, while actual lookup still sees the current declarations.
    if doc.source(rhs.child_by_field_name("method").unwrap_or(rhs)) != "new" {
        return super::projection(paths, doc, rhs, |obj| {
            constant_value(paths, doc, obj, owner, depth + 1)
        });
    }
    let class = match rhs.child_by_field_name("receiver") {
        Some(n) if matches!(n.kind(), "constant" | "generic_instance_type") => {
            paths.typed(doc.source(n))
        }
        None if !owner.is_empty() => paths.typed(&format!("::{owner}")),
        _ => return None,
    };
    Some(Summary::ClassCall {
        owner: class,
        name: "new".into(),
        call: Box::new(CallShape::new(doc, rhs, |_| Summary::Unknown)?),
    })
}
