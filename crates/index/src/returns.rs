//! Keep only simple return paths. Resolve their members on the actual
//! receiver at query time, including overrides from other files.
use super::{Document, Interner, Limits, Node, Summary, TypeRef, literal_type};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Exit {
    pub source: Source,
    pub discard_nil: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source {
    Unknown,
    Member(String),
    Call {
        member: String,
        arity: usize,
        name: String,
        guarded: bool,
        block_result: Option<Box<TypeRef>>,
    },
    Index {
        member: String,
        arity: usize,
        subscript: Subscript,
    },
    Constant(TypeRef),
    Literal(TypeRef),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Subscript {
    pub wrapper: Option<Box<str>>,
    pub optional: bool,
    // Tuple access depends on the literal key, not just its type.
    pub key: Option<Box<str>>,
}

impl Subscript {
    pub(super) fn new(doc: &Document, expr: Node, index: Node) -> Self {
        let key = index
            .child_by_field_name("arguments")
            .and_then(single)
            .filter(|n| matches!(n.kind(), "integer" | "symbol" | "string"))
            .map(|n| doc.source(n).into());
        Self {
            wrapper: (expr != index).then(|| {
                doc.source(expr.child_by_field_name("method").unwrap())
                    .into()
            }),
            optional: doc.source(index).ends_with('?'),
            key,
        }
    }
}

// The limit on evaluating inputs need not discard any of the labels.
// Unknown arguments have a slot but no stored expression.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Arguments {
    pub labels: Box<[Option<String>]>,
    pub inputs: Box<[(usize, Summary)]>,
}

// Keep the labels and symbolic inputs in source order. A dynamic splat
// leaves the layout open, while an unknown value still occupies a slot.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CallShape {
    pub block: bool,
    pub args: Option<Arguments>,
    pending: Option<Box<Pending>>,
    truncated: bool,
}

// Only a competing restriction needs the reaching writes of a local.
// Keep one bounded source fragment per such call, never a syntax tree.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Pending {
    source: Box<str>,
    depth: u8,
    slots: Vec<Slot>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Slot {
    index: usize,
    range: std::ops::Range<usize>,
    #[serde(skip)]
    value: std::sync::OnceLock<(Option<Box<Summary>>, bool)>,
}

impl PartialEq for Slot {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.range == other.range
    }
}
impl Eq for Slot {}

pub(super) enum Evidence<'a> {
    Shape,
    Projection(&'a Interner),
    Factory(&'a Interner, Node<'a>, u8),
    Send(&'a Interner, Node<'a>, u8),
}

impl CallShape {
    pub(super) fn new<'a>(
        doc: &'a Document,
        expr: Node<'a>,
        evidence: Evidence<'a>,
    ) -> Option<Self> {
        let mut call = super::calls::Call::from_expr(doc, expr)?;
        let mut shape = Self {
            block: call.block.is_some(),
            args: None,
            pending: None,
            truncated: false,
        };
        if call.expand_splats(doc).is_none() {
            return Some(shape);
        }
        let mut inputs = Vec::new();
        // Constants are paths until lookup determines whether they name a
        // type or a value. Use the same representation as a returned constant.
        if let Evidence::Projection(paths) = evidence {
            if call.args.len() > Limits::INDEX_SEND_ARGS {
                return None;
            }
            for (i, arg) in call.args.iter().enumerate() {
                let value = arg.value();
                if value.kind() == "constant" {
                    inputs.push((
                        i,
                        Summary::Paths(Box::new([Exit {
                            source: Source::Constant(paths.typed(doc.source(value))),
                            discard_nil: false,
                        }])),
                    ));
                } else if let Some(ty) = super::literal_summary(paths, doc, value) {
                    inputs.push((i, Summary::Named(ty)));
                }
            }
        }
        let factory = matches!(evidence, Evidence::Factory(..));
        if let Evidence::Factory(paths, method, depth) | Evidence::Send(paths, method, depth) =
            evidence
        {
            if call.args.len() > Limits::INDEX_SEND_ARGS {
                if !factory {
                    Limits::hit("INDEX_SEND_ARGS");
                    return None;
                }
                shape.truncated = true;
            }
            for (i, arg) in call.args.iter().take(Limits::INDEX_SEND_ARGS).enumerate() {
                let value = arg.value();
                let summary = if factory
                    && value.kind() == "identifier"
                    && expr.parent() == method.child_by_field_name("body")
                    && expr.prev_named_sibling().is_none()
                {
                    // A parameter used in the first statement has no preceding writes.
                    super::summarize_expr(paths, doc, method, value)
                } else if factory
                    && matches!(value.kind(), "identifier" | "call")
                    && super::can_defer(method)
                {
                    let pending = shape.pending.get_or_insert_with(|| {
                        Box::new(Pending {
                            source: doc.fragment(method),
                            depth,
                            slots: Vec::new(),
                        })
                    });
                    let base = method.start_byte();
                    pending.slots.push(Slot {
                        index: i,
                        range: value.start_byte() - base..value.end_byte() - base,
                        value: Default::default(),
                    });
                    None
                } else {
                    super::receiver_projection(paths, doc, method, value, depth)
                        .or_else(|| super::literal_summary(paths, doc, value).map(Summary::Named))
                };
                if let Some(value) = summary {
                    inputs.push((i, value));
                }
            }
        }
        shape.args = Some(Arguments {
            labels: call
                .args
                .iter()
                .map(|a| a.name.map(str::to_owned))
                .collect(),
            inputs: inputs.into_boxed_slice(),
        });
        Some(shape)
    }

    pub(super) fn reset_inputs(&mut self) {
        if let Some(pending) = &mut self.pending {
            for slot in &mut pending.slots {
                slot.value.take();
            }
        }
    }

    /// Resolve only the positions used by viable overloads. Cached values
    /// are symbolic, so the same body can be queried under different targets.
    #[must_use]
    pub fn visit_inputs(
        &self,
        method: &super::Declaration,
        needed: impl Fn(usize) -> bool,
        mut visit: impl FnMut(usize, &Summary),
    ) -> bool {
        let Some(args) = &self.args else { return false };
        for (i, arg) in &args.inputs {
            if needed(*i) {
                visit(*i, arg);
            }
        }
        let mut limited =
            self.truncated && (Limits::INDEX_SEND_ARGS..args.labels.len()).any(&needed);
        if let Some(pending) = &self.pending {
            let mut parsed = None;
            for slot in &pending.slots {
                if !needed(slot.index) {
                    continue;
                }
                let (value, hit) = slot.value.get_or_init(|| {
                    let doc = parsed.get_or_insert_with(|| {
                        Document::new(&mut crate::parser(), pending.source.to_string(), 0)
                    });
                    let Some(body) = super::method_fragment(doc) else {
                        return (None, true);
                    };
                    let Some(expr) = body
                        .named_descendant_for_byte_range(slot.range.start, slot.range.end)
                        .filter(|n| n.byte_range() == slot.range)
                    else {
                        return (None, true);
                    };
                    let (value, limit) = Limits::isolated(|| {
                        super::deferred::wider(|| {
                            super::receiver_projection(
                                &method.paths,
                                doc,
                                body,
                                expr,
                                pending.depth,
                            )
                        })
                    });
                    (value.map(Box::new), limit.is_some())
                });
                limited |= hit;
                if let Some(value) = value {
                    visit(slot.index, value);
                }
            }
        }
        limited
    }
}

pub(super) fn constructor<'a>(
    doc: &'a Document,
    expr: Node<'a>,
    evidence: Evidence<'a>,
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
    CallShape::new(doc, expr, evidence)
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
    constructor(&branch, expr, Evidence::Shape)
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
    if count > crate::deferred::budget(Limits::INDEX_FORWARD_ARGS) {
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
    let mut budget = crate::deferred::budget(Limits::INDEX_WRITE_STEPS);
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

// An early return inside a loop can see any earlier iteration. A literal
// initial value is still a type witness if every write preserves that type.
// Check nested arguments too, since assignment is an expression in Crystal.
pub(super) fn invariant_local(
    types: &Interner,
    doc: &Document,
    body: Node,
    read: Node,
    writes: &[Node],
) -> Option<Summary> {
    let name = doc.source(read);
    let first = writes.iter().find(|n| {
        n.child_by_field_name("lhs")
            .is_some_and(|lhs| doc.source(lhs) == name)
    })?;
    if first.kind() != "assign"
        || first.parent()? != body
        || first.end_byte() > read.start_byte()
        || !body.byte_range().contains(&read.start_byte())
    {
        return None;
    }
    let ty = super::literal_summary(types, doc, first.child_by_field_name("rhs")?)?;
    let mut budget = super::Steps::new(
        super::deferred::budget(Limits::INDEX_WRITE_STEPS),
        "INDEX_WRITE_STEPS",
    );
    let mut pending = vec![body];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "assign" | "op_assign"
                if node
                    .children_by_field_name("lhs", &mut node.walk())
                    .any(|lhs| doc.source(lhs) == name) =>
            {
                let rhs = super::literal_summary(types, doc, node.child_by_field_name("rhs")?)?;
                if node.kind() == "assign" {
                    if node.named_child_count() != 2 || ty != rhs {
                        return None;
                    }
                } else {
                    let op = node
                        .named_children(&mut node.walk())
                        .find(|n| n.kind() == "operator")?;
                    if crate::types::numbers::arithmetic(
                        ty.as_str(),
                        doc.source(op).strip_suffix('=')?,
                        rhs.as_str(),
                    ) != Some(ty.as_str())
                    {
                        return None;
                    }
                }
            }
            // A shadow, destructuring write or compile-time splice can
            // change the binding without a simple assignment to its name.
            "out" | "splat" | "param_list" | "type_declaration" | "rescue" => return None,
            kind if kind.starts_with("macro_") => return None,
            _ => {}
        }
        for child in node.named_children(&mut node.walk()) {
            budget.visit()?;
            if child.named_child_count() != 0 {
                let src = doc.source(child);
                // A macro can construct a variable name from fragments.
                if src.contains(name) || src.contains("{{") || src.contains("{%") {
                    pending.push(child);
                }
            }
        }
    }
    Some(Summary::Named(ty))
}

// Follow one local alias of a field. A parameter, shadowing block or
// competing write must not turn into a same-named getter.
fn call_receiver<'a>(doc: &Document, method: Node<'a>, recv: Node<'a>) -> Option<(Node<'a>, bool)> {
    if recv.kind() != "identifier" {
        return Some((recv, false));
    }
    let body = method.child_by_field_name("body")?;
    let mut budget = crate::deferred::budget(Limits::INDEX_WRITE_STEPS);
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
    // Match ordinary return flow. An exiting fallback contributes no
    // value. Parentheses and predicate suffixes turn a getter into a call.
    if depth > 0 && super::flow::raises(doc, expr) {
        return Some(());
    }
    // A fallback we cannot summarize still leaves the other operands
    // available for dispatch. Keep its uncertainty in the result.
    let source = match source(types, doc, method, expr) {
        Some(source) => source,
        None if depth > 0 => Source::Unknown,
        None => return None,
    };
    super::add_alternative(
        out,
        Exit {
            source,
            discard_nil,
        },
    )
}

// Retain just enough of a call to distinguish positional overloads.
// A break in the block can supply a different result.
pub(super) fn check_block(doc: &Document, expr: Node) -> Option<()> {
    if let Some(node) = expr.child_by_field_name("block")
        && doc.source(node).contains("break")
        && !super::flow::Flow::expression(doc, node)?.breaks.is_empty()
    {
        return None;
    }
    Some(())
}

pub(super) fn projection_shape(doc: &Document, expr: Node) -> Option<(usize, bool)> {
    check_block(doc, expr)?;
    let mut count = 0;
    let mut has_block = expr.child_by_field_name("block").is_some();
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
    let mut budget = crate::deferred::budget(Limits::INDEX_WRITE_STEPS);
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

// Recognize only the single implicit send in receiver.method(&.[key]).
pub(super) fn index_call<'a>(expr: Node<'a>) -> Option<Node<'a>> {
    if expr.has_error() || expr.child_by_field_name("receiver").is_none() {
        return None;
    }
    if expr.kind() == "index_call" {
        return Some(expr);
    }
    if expr.kind() != "call"
        || expr.child_by_field_name("method").is_none()
        || expr.child_by_field_name("block").is_some()
    {
        return None;
    }
    let block = single(expr.child_by_field_name("arguments")?)?;
    let call = single(single(block)?)?;
    (block.kind() == "block_argument"
        && call.kind() == "index_call"
        && call.child_by_field_name("receiver").is_none())
    .then_some(call)
}

fn source(types: &Interner, doc: &Document, method: Node, expr: Node) -> Option<Source> {
    let member = |id| member_name(doc, method, id);
    if let Some(index) = index_call(expr) {
        let (arity, false) = projection_shape(doc, index)? else {
            return None;
        };
        return Some(Source::Index {
            member: member(expr.child_by_field_name("receiver")?)?,
            arity,
            subscript: Subscript::new(doc, expr, index),
        });
    }
    Some(match expr.kind() {
        "constant" => Source::Constant(types.typed(doc.source(expr))),
        "identifier" | "instance_var" | "class_var" => Source::Member(member(expr)?),
        "call"
            if expr
                .child_by_field_name("receiver")
                .is_none_or(|n| n.kind() == "self")
                && expr.child(0)?.kind() != "::"
                && projection_shape(doc, expr)? == (0, false) =>
        {
            Source::Member(member(expr.child_by_field_name("method")?)?)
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
                block_result: block.then(|| super::block_summary(types, doc, Some(method), expr)),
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
        call: Box::new(CallShape::new(doc, rhs, Evidence::Shape)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_inputs_are_cached_only_for_requested_positions() {
        let source = "def make\n  a = :id\n  b = 1\n  Store.build(a, key: b)\nend";
        let index = crate::Index::fragment(&mut crate::parser(), source.into(), "Shop").unwrap();
        let d = &index.declarations[0];
        let Some(Summary::ClassCall { call, .. }) = &d.ty else {
            panic!()
        };
        let original = call.clone();
        let slots = &call.pending.as_ref().unwrap().slots;
        assert!(slots.iter().all(|s| s.value.get().is_none()));
        for _ in 0..2 {
            let mut seen = Vec::new();
            assert!(!call.visit_inputs(
                d,
                |i| i == 1,
                |i, v| {
                    assert!(matches!(v, Summary::Named(t) if t.as_str() == "Int32"));
                    seen.push(i);
                }
            ));
            assert_eq!(seen, [1]);
            assert!(slots[0].value.get().is_none());
            assert!(slots[1].value.get().is_some());
            assert_eq!(
                call, &original,
                "cache state must not affect overload agreement"
            );
        }
    }
}
