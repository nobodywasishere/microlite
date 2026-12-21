//! Parse a call and map its arguments to declaration slots. Macro expansion
//! and semantic dispatch use the same checks before considering any types.
use super::{Declaration, Document, Limits, Node, ParameterKind, conditions};
use crate::syntax::ancestors;

pub struct Argument<'a> {
    pub node: Node<'a>,
    pub name: Option<&'a str>,
}

impl<'a> Argument<'a> {
    pub fn value(&self) -> Node<'a> {
        if self.node.kind() == "named_expr" {
            self.node.named_child(1).unwrap_or(self.node)
        } else {
            self.node
        }
    }
}

// The same labels, required slots and splats apply to both source calls
// and symbolic calls retained by a closed declaration.
pub fn map_slots<'a>(
    d: &Declaration,
    labels: impl ExactSizeIterator<Item = Option<&'a str>>,
    complete: bool,
) -> Option<Vec<usize>> {
    match_slots(d, labels, complete).ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SlotError {
    Extra(usize),
    UnknownLabel(usize),
    Duplicate(usize),
    Missing(usize),
}

pub fn match_slots<'a>(
    d: &Declaration,
    labels: impl ExactSizeIterator<Item = Option<&'a str>>,
    complete: bool,
) -> Result<Vec<usize>, SlotError> {
    use ParameterKind::*;
    use SlotError::*;
    let params = &d.parameters;
    let mut result = Vec::with_capacity(labels.len());
    let mut pos = 0;
    for (arg, label) in labels.enumerate() {
        let i = if let Some(name) = label {
            params
                .iter()
                .position(|p| {
                    matches!(p.kind, Positional | Named) && p.name == name && p.name != "_"
                })
                .or_else(|| params.iter().position(|p| p.kind == Keywords))
                .ok_or(UnknownLabel(arg))?
        } else {
            match params.get(pos).ok_or(Extra(arg))?.kind {
                Positional => {
                    pos += 1;
                    pos - 1
                }
                Splat => pos,
                _ => return Err(Extra(arg)),
            }
        };
        if !matches!(params[i].kind, Splat | Keywords) && result.contains(&i) {
            return Err(Duplicate(arg));
        }
        result.push(i);
    }
    if complete
        && let Some((slot, _)) = params
            .iter()
            .enumerate()
            .find(|(i, p)| p.required && !result.contains(i))
    {
        return Err(Missing(slot));
    }
    Ok(result)
}

pub fn is_super(doc: &Document, expr: Node) -> bool {
    if !doc.source(expr).starts_with("super") {
        return false;
    }
    let method = expr.child_by_field_name("method").unwrap_or(expr);
    doc.source(method) == "super"
        && expr.child_by_field_name("receiver").is_none()
        && method.prev_sibling().is_none_or(|n| n.kind() != "::")
        && !method
            .parent()
            .is_some_and(|n| n.child_by_field_name("name") == Some(method))
}

fn label<'a>(doc: &'a Document, node: Node<'a>) -> Option<&'a str> {
    let name = doc.source(node.child_by_field_name("name")?);
    Some(
        name.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(name),
    )
}

pub struct Call<'a> {
    pub method: Node<'a>,
    pub args: Vec<Argument<'a>>,
    active: usize,
    pub block: Option<Node<'a>>,
}

impl<'a> Call<'a> {
    fn new(method: Node<'a>) -> Option<Self> {
        if !matches!(method.kind(), "identifier" | "operator") || method.is_missing() {
            return None;
        }
        Some(Self {
            method,
            args: vec![],
            active: 0,
            block: method
                .parent()
                .filter(|p| p.child_by_field_name("method") == Some(method))
                .and_then(|p| p.child_by_field_name("block")),
        })
    }

    pub fn from_expr(doc: &'a Document, expr: Node<'a>) -> Option<Self> {
        if expr.has_error() {
            return None;
        }
        if expr.kind() == "method_proc" {
            let mut call = Self::new(expr.child_by_field_name("method")?)?;
            if let Some(params) = expr.child_by_field_name("params") {
                call.args.extend(
                    params
                        .named_children(&mut params.walk())
                        .filter(|n| !n.is_extra())
                        .map(|node| Argument { node, name: None }),
                );
            }
            return Some(call);
        }
        if matches!(expr.kind(), "assign_call" | "op_assign") {
            let (method, assignment) = if expr.kind() == "op_assign" {
                // x += y sends +(y) to the old value. The short-circuit
                // assignments test truthiness and do not send operators.
                let op = expr
                    .named_children(&mut expr.walk())
                    .find(|n| n.kind() == "operator")?;
                if matches!(doc.source(op), "&&=" | "||=") {
                    return None;
                }
                (op, expr)
            } else {
                let parent = expr.parent().filter(|p| p.kind() == "assign")?;
                (expr.child_by_field_name("method")?, parent)
            };
            let mut call = Self::new(method)?;
            call.args.push(Argument {
                node: assignment.child_by_field_name("rhs")?,
                name: None,
            });
            return Some(call);
        }
        // Bracket arguments use the same parameter mapping, without
        // turning [] into a normal call for signature or parameter hints.
        if expr.kind() == "index_call" {
            let list = expr.child_by_field_name("arguments")?;
            let mut args: Vec<_> = list
                .named_children(&mut list.walk())
                .filter(|n| !n.is_extra())
                .map(|node| Argument { node, name: None })
                .collect();
            if let Some(parent) = expr.parent()
                && parent.kind() == "assign"
                && parent.child_by_field_name("lhs") == Some(expr)
            {
                let rhs = parent.child_by_field_name("rhs")?;
                args.push(Argument {
                    node: rhs,
                    name: None,
                });
            }
            return Some(Self {
                method: expr.child_by_field_name("method")?,
                args,
                active: 0,
                block: None,
            });
        }
        // While typing "foo(1) {" the unfinished block can be a sibling.
        if expr.next_named_sibling().is_some_and(|next| {
            next.is_error()
                && next.start_position().row == expr.end_position().row
                && matches!(next.child(0).map(|n| n.kind()), Some("(" | "{" | "do"))
        }) {
            return None;
        }
        // An unqualified zero-argument call is a bare identifier. Name
        // lookup has already excluded locals. Declarations are not calls.
        if expr.kind() == "identifier" {
            let parent = expr.parent()?;
            if parent.is_error() || parent.child_by_field_name("name") == Some(expr) {
                return None;
            }
        } else if !matches!(expr.kind(), "call" | "implicit_object_call") {
            return None;
        }
        if let Some(args) = expr.child_by_field_name("arguments") {
            return Self::from_list(doc, args, 0);
        }
        let mut call = Self::new(expr.child_by_field_name("method").unwrap_or(expr))?;
        if is_super(doc, expr) {
            call.forward_parameters(doc, expr)?;
        }
        Some(call)
    }

    // Dispatch and return inference need the same argument layout. Keep
    // the original call for editor features that operate on written slots.
    pub fn expanded(doc: &'a Document, expr: Node<'a>) -> Option<Self> {
        let mut call = Self::from_expr(doc, expr)?;
        call.expand_splats(doc)?;
        Some(call)
    }

    // A literal tuple fixes the arity and preserves each argument's
    // source range. Only one unambiguous reaching write can stand in for it.
    pub fn expand_splats(&mut self, doc: &'a Document) -> Option<()> {
        if !self
            .args
            .iter()
            .any(|a| matches!(a.node.kind(), "splat" | "double_splat"))
        {
            return Some(());
        }
        let mut budget = Limits::INDEX_WRITE_STEPS;
        for arg in std::mem::take(&mut self.args) {
            let kind = match arg.node.kind() {
                "splat" => "tuple",
                "double_splat" => "named_tuple",
                _ => {
                    self.args.push(arg);
                    continue;
                }
            };
            let mut tuple = arg.node.named_child(0)?;
            if tuple.kind() == "identifier" {
                let scope = ancestors(tuple)
                    .take_while(|n| !crate::syntax::is_scope(n.kind()))
                    .find(|n| n.kind() == "expressions")?;
                tuple = conditions::assigned_before(doc, scope, tuple, &mut budget)?;
            }
            if tuple.kind() != kind
                || tuple.has_error()
                || Limits::reached(
                    "LITERAL_ITEMS",
                    self.args.len() + tuple.named_child_count() > Limits::LITERAL_ITEMS,
                )
            {
                return None;
            }
            for node in tuple
                .named_children(&mut tuple.walk())
                .filter(|n| !n.is_extra())
            {
                if matches!(node.kind(), "splat" | "double_splat") {
                    return None;
                }
                let name = if kind == "named_tuple" {
                    Some(label(doc, node)?)
                } else {
                    None
                };
                self.args.push(Argument { node, name });
            }
        }
        Some(())
    }

    // The normalizer expands bare super to the enclosing method's local
    // parameters. super() is an explicit argument list and bypasses this.
    fn forward_parameters(&mut self, doc: &'a Document, expr: Node<'a>) -> Option<()> {
        let method = ancestors(expr).find(|n| n.kind() == "method_def")?;
        let Some(params) = method.child_by_field_name("params") else {
            return Some(());
        };
        let mut named = false;
        for param in params.named_children(&mut params.walk()) {
            match param.kind() {
                "param" => {
                    let node = param.child_by_field_name("name")?;
                    let name = named.then(|| {
                        let id = param.child_by_field_name("extern_name").unwrap_or(node);
                        doc.source(id).trim_start_matches('@')
                    });
                    self.args.push(Argument { node, name });
                }
                "splat_param" if param.child_by_field_name("name").is_none() => named = true,
                // An unknown number of arguments cannot select one overload.
                "splat_param" | "double_splat_param" => return None,
                _ => {}
            }
        }
        Some(())
    }

    // Only direct commas count. Commas inside a nested call, literal or
    // block belong to the expression tree under one argument.
    pub fn from_list(doc: &'a Document, list: Node<'a>, byte: usize) -> Option<Self> {
        let (method, start) = if list.is_error() {
            // An unfinished "fetch(" often leaves a bare identifier followed
            // by an ERROR sibling. Use its open delimiter, never a text scan.
            let open = list
                .children(&mut list.walk())
                .take_while(|n| n.end_byte() <= byte)
                .filter(|n| matches!(n.kind(), "(" | ")"))
                .last()
                .filter(|n| n.kind() == "(")?;
            let at = open.start_byte();
            let id = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(at.checked_sub(1)?, at)?;
            if id
                .parent()
                .is_some_and(|n| n.child_by_field_name("name") == Some(id))
                || id
                    .prev_sibling()
                    .is_some_and(|n| matches!(n.kind(), "def" | "macro" | "fun"))
            {
                return None;
            }
            (id, open.end_byte())
        } else {
            let call = list
                .parent()
                .filter(|n| matches!(n.kind(), "call" | "implicit_object_call"))?;
            (call.child_by_field_name("method")?, list.start_byte())
        };
        let mut call = Self::new(method)?;
        for n in list.children(&mut list.walk()) {
            if n.start_byte() < start || (list.is_error() && n.start_byte() >= byte) {
                continue;
            }
            if n.kind() == "," && n.end_byte() <= byte {
                call.active += 1;
            }
            if !n.is_named() || n.is_missing() || n.is_extra() || n.is_error() {
                continue;
            }
            // A forwarded &proc or &.method is the block, not a positional value.
            if n.kind() == "block_argument" {
                call.block = Some(n);
                continue;
            }
            let name = match n.kind() {
                "named_expr" => label(doc, n),
                // While typing "fetch(limit: )" the colon is an ERROR node.
                "identifier" if list.has_error() && doc.text[n.end_byte()..].starts_with(':') => {
                    Some(doc.source(n))
                }
                _ => None,
            };
            call.args.push(Argument { node: n, name });
        }
        Some(call)
    }

    pub fn at(doc: &'a Document, byte: usize) -> Option<Self> {
        let before = doc.text[..byte].trim_end().len();
        let leaf = doc
            .tree
            .root_node()
            .descendant_for_byte_range(before.checked_sub(1)?, before)?;
        if leaf.kind() == "comment" && !doc.text[before..byte].contains('\n') {
            return None;
        }
        for list in ancestors(leaf) {
            if list.kind() == "argument_list" {
                if list.end_byte() <= byte {
                    let closed = list
                        .child(list.child_count().saturating_sub(1))
                        .is_some_and(|n| n.kind() == ")" && !n.is_missing());
                    let bare = list.child(0).is_some_and(|n| n.kind() != "(");
                    if closed || (bare && doc.text[before..byte].contains('\n')) {
                        continue;
                    }
                }
                if let Some(call) = Self::from_list(doc, list, byte) {
                    return Some(call);
                }
            } else if list.is_error()
                && let Some(call) = Self::from_list(doc, list, byte)
            {
                return Some(call);
            }
        }
        None
    }

    pub fn block_matches(&self, d: &Declaration) -> bool {
        if self.method_pointer() {
            return d.macro_scope.is_none() && !d.accepts_block();
        }
        // Macro lookup only checks positional and keyword arguments. A
        // missing &block becomes a Nop, and yield can use an unnamed block.
        d.macro_scope.is_some() || self.block.is_some() == d.accepts_block()
    }

    pub fn method_pointer(&self) -> bool {
        self.method
            .parent()
            .is_some_and(|expr| expr.kind() == "method_proc")
    }

    // Match shape, not types. An unknown expansion makes later positions
    // uncertain; treat the entire mapping as unavailable in that case.
    pub fn mapping(&self, d: &Declaration, complete: bool) -> Option<Vec<usize>> {
        if complete && !self.block_matches(d) {
            return None;
        }
        if self
            .args
            .iter()
            .any(|arg| matches!(arg.node.kind(), "splat" | "double_splat"))
        {
            return None;
        }
        self.match_arguments(d, complete).ok()
    }

    /// Shared by dispatch and diagnostics after splat expansion. A failed
    /// mapping retains the argument responsible for the mismatch.
    pub fn match_arguments(
        &self,
        d: &Declaration,
        complete: bool,
    ) -> Result<Vec<usize>, SlotError> {
        match_slots(d, self.args.iter().map(|arg| arg.name), complete)
    }

    pub fn active_parameter(&self, d: &Declaration) -> Option<usize> {
        if self.active >= self.args.len()
            && self.block.is_some_and(|b| b.kind() == "block_argument")
        {
            return d
                .parameters
                .iter()
                .position(|p| p.kind == ParameterKind::Block);
        }
        let mapped = self.mapping(d, false)?;
        mapped.get(self.active).copied().or_else(|| {
            d.parameters
                .iter()
                .enumerate()
                .position(|(i, p)| p.kind == ParameterKind::Splat || !mapped.contains(&i))
        })
    }
}

pub fn accepts_call<'a>(doc: &'a Document, expr: Node<'a>, d: &Declaration) -> bool {
    Call::expanded(doc, expr)
        .and_then(|call| call.mapping(d, true))
        .is_some()
}

// Use the same positional and named argument mapping for inferring a
// declaration's parameters as for the labels at its call sites.
pub fn argument_for<'a>(
    doc: &'a Document,
    expr: Node<'a>,
    d: &Declaration,
    index: usize,
) -> Option<Option<Node<'a>>> {
    let call = Call::expanded(doc, expr)?;
    let map = call.mapping(d, true)?;
    let Some(i) = map.iter().position(|&j| j == index) else {
        return Some(None);
    };
    let arg = call.args[i].node;
    Some(Some(if arg.kind() == "named_expr" {
        arg.named_child(1)?
    } else {
        arg
    }))
}
