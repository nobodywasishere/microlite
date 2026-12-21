//! One bounded walk identifies reachable values for return hints, blocks,
//! and closed-file summaries. None is a real Nil path, e.g. a missing else.
use super::{Document, Limits, Node, Steps};

pub(super) fn raises(doc: &Document, node: Node) -> bool {
    match node.kind() {
        "identifier" => doc.source(node) == "raise",
        "call" => {
            node.child_by_field_name("receiver").is_none()
                && node
                    .child_by_field_name("method")
                    .is_some_and(|m| doc.source(m) == "raise")
        }
        _ => false,
    }
}

// Only a normally completed protected body reaches its else clause.
// Its writes need not have occurred on a rescue or ensure path.
pub fn successful_body(clause: Node) -> Option<Node> {
    if clause.kind() != "else" {
        return None;
    }
    let parent = clause.parent()?;
    if !matches!(parent.kind(), "begin" | "method_def" | "block" | "proc") {
        return None;
    }
    parent.child_by_field_name("body")
}

// In "a = f rescue g" the grammar wraps the statement, but the
// assignment receives either f's value or the fallback g.
pub fn protected_write(statement: Node) -> Option<Node> {
    if !matches!(statement.kind(), "modifier_rescue" | "modifier_ensure") {
        return None;
    }
    statement.named_child(0).filter(|n| n.kind() == "assign")
}

// A splat changes which values a write receives, not the identity or
// source range of its target. Call only for left-hand side fields.
pub fn write_target(lhs: Node) -> Node {
    if lhs.kind() == "splat" {
        lhs.named_child(0).unwrap_or(lhs)
    } else {
        lhs
    }
}

pub fn binding_parent(id: Node) -> Option<Node> {
    let parent = id.parent()?;
    if parent.kind() == "splat" {
        parent.parent()
    } else {
        Some(parent)
    }
}

// Keep only the target's position in closed files. The shape on the
// right can depend on a type supplied much later by a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Unpack {
    pos: usize,
    count: usize,
    splat: Option<usize>,
}

impl Unpack {
    pub fn project(self, ty: &str) -> Option<String> {
        use super::types::generics;
        // Only assignments slice arrays. A single array yielded to a
        // block remains one argument, regardless of its parameters.
        if let Some(("Array", args)) = generics::applied(ty)
            && let [element] = args.as_slice()
        {
            let result = if self.splat == Some(self.pos) {
                ty
            } else {
                element
            };
            return Some(result.to_owned());
        }
        generics::destructure(ty, self.pos, self.count, self.splat)
    }
}

pub enum Assigned<'a> {
    Direct(Node<'a>),
    Unpack(Unpack, Vec<Node<'a>>),
}

pub fn assigned<'a>(assign: Node<'a>, id: Node<'a>) -> Option<Assigned<'a>> {
    // A compound write stores the operator's result. Its left operand
    // still refers to the previous write.
    if assign.kind() == "op_assign" && assign.child_by_field_name("lhs") == Some(id) {
        return Some(Assigned::Direct(assign));
    }
    // Ordinary writes need no allocation or field projection.
    if assign.named_child_count() == 2 && assign.child_by_field_name("lhs") == Some(id) {
        if let Some(parent) = assign
            .parent()
            .filter(|p| protected_write(*p) == Some(assign))
        {
            return Some(Assigned::Direct(parent));
        }
        return Some(Assigned::Direct(assign.child_by_field_name("rhs")?));
    }
    let lhs = assign
        .children_by_field_name("lhs", &mut assign.walk())
        .filter(Node::is_named)
        .collect::<Vec<_>>();
    let pos = lhs.iter().position(|&n| write_target(n) == id)?;
    let mut splats = lhs.iter().enumerate().filter(|(_, n)| n.kind() == "splat");
    let splat = splats.next().map(|(i, _)| i);
    if splats.next().is_some() {
        return None;
    }
    let rhs = assign
        .children_by_field_name("rhs", &mut assign.walk())
        .filter(Node::is_named)
        .collect::<Vec<_>>();
    if rhs.is_empty() || rhs.iter().any(|n| n.kind() == "splat") {
        return None;
    }
    if splat.is_none() && lhs.len() == rhs.len() {
        return Some(Assigned::Direct(rhs[pos]));
    }
    Some(Assigned::Unpack(
        Unpack {
            pos,
            count: lhs.len(),
            splat,
        },
        rhs,
    ))
}

// In a = cache[key] = b = value every write receives the same value.
// Follow only a single RHS, never calls, block bodies or conditional writes.
pub fn assignments(node: Node) -> impl Iterator<Item = Node> {
    std::iter::successors(Some(node), |n| {
        let mut value = n.child_by_field_name("rhs")?;
        while value.kind() == "expressions" && value.named_child_count() == 1 {
            value = value.named_child(0)?;
        }
        (matches!(value.kind(), "assign" | "op_assign")
            && n.kind() == "assign"
            && n.children_by_field_name("rhs", &mut n.walk())
                .nth(1)
                .is_none())
        .then_some(value)
    })
}

pub(crate) fn endless(node: Node) -> bool {
    let Some(mut cond) = node.child_by_field_name("cond") else {
        return false;
    };
    while cond.kind() == "expressions" && cond.named_child_count() == 1 {
        cond = cond.named_child(0).unwrap();
    }
    matches!(
        (node.kind(), cond.kind()),
        ("while", "true") | ("until", "false" | "nil")
    )
}

// Crystal packs multiple control arguments into a tuple.
pub fn exit_tuple(node: Node) -> bool {
    node.kind() == "argument_list"
        && node
            .parent()
            .is_some_and(|p| matches!(p.kind(), "return" | "break" | "next"))
}

// Type tests stay symbolic until the receiver and method scope are known.
#[derive(Debug, PartialEq, Eq, Clone, serde::Serialize, serde::Deserialize)]
pub enum Guard {
    Truth(bool),
    Is(String, bool),
    Pattern(String, bool),
    Responds(String, bool),
    Both(Box<[Guard; 2]>),
    Either(Box<[Option<Guard>; 2]>),
}

#[derive(PartialEq)]
enum Scope {
    Method,
    Block,
    Expression,
    Ensure,
}

pub struct Flow<'a> {
    doc: &'a Document,
    scope: Scope,
    budget: Steps,
    pub incomplete: bool,
    pub values: Vec<Option<Node<'a>>>,
    pub breaks: Vec<Option<Node<'a>>>,
    loop_breaks: Option<Vec<Option<Node<'a>>>>,
    pub writes: Vec<Node<'a>>,
}

impl<'a> Flow<'a> {
    fn new(doc: &'a Document, scope: Scope, budget: Steps) -> Self {
        Self {
            doc,
            scope,
            budget,
            incomplete: false,
            values: vec![],
            breaks: vec![],
            loop_breaks: None,
            writes: vec![],
        }
    }

    pub fn exits(doc: &'a Document, node: Node<'a>) -> bool {
        Self::new(
            doc,
            Scope::Method,
            Steps::new(
                crate::deferred::budget(Limits::INDEX_FLOW_STEPS),
                "INDEX_FLOW_STEPS",
            ),
        )
        .return_paths(Some(node), false)
            == Some(false)
    }

    pub fn collect(doc: &'a Document, node: Node<'a>, budget: usize) -> Option<Self> {
        Self::collect_with(doc, node, Steps::new(budget, "INDEX_FLOW_STEPS"))
    }

    pub(super) fn expression(doc: &'a Document, node: Node<'a>) -> Option<Self> {
        Self::collect_with(
            doc,
            node,
            Steps::new(
                crate::deferred::budget(Limits::INDEX_EXPRESSION_STEPS),
                "INDEX_EXPRESSION_STEPS",
            ),
        )
    }

    // An expanded method body has no enclosing method_def node, but return
    // still contributes a value to that method, even from inside a block.
    pub fn method_body(doc: &'a Document, budget: Steps) -> Option<Self> {
        let mut paths = Self::new(doc, Scope::Method, budget);
        paths.return_paths(Some(doc.tree.root_node()), true)?;
        Some(paths)
    }

    pub fn collect_with(doc: &'a Document, node: Node<'a>, budget: Steps) -> Option<Self> {
        // An unfinished expression can swallow the closing end. Only
        // collect explicit exits from intact statements after the signature.
        if node.is_error() && node.child(0)?.kind() == "def" {
            let mut paths = Self::new(doc, Scope::Method, budget);
            paths.incomplete = true;
            for stmt in node
                .named_children(&mut node.walk())
                .filter(|n| n.kind() != "param_list")
            {
                if stmt.has_error() || !paths.return_paths(Some(stmt), false)? {
                    break;
                }
            }
            return Some(paths);
        }
        if node.has_error() {
            return None;
        }
        let scope = match node.kind() {
            "method_def" => Scope::Method,
            "block" => Scope::Block,
            _ => Scope::Expression,
        };
        let mut paths = Self::new(doc, scope, budget);
        if paths.scope == Scope::Expression {
            paths.return_paths(Some(node), true)?;
        } else {
            paths.protected_paths(node, true)?;
        }
        Some(paths)
    }

    // Break and next belong to the nearest loop or block. A return
    // still belongs to the outer method, even inside a nested loop.
    fn loop_body(&mut self, node: Node<'a>) -> Option<Vec<Option<Node<'a>>>> {
        let outer = self.loop_breaks.replace(vec![]);
        self.return_paths(node.child_by_field_name("body"), false)?;
        std::mem::replace(&mut self.loop_breaks, outer)
    }

    pub(crate) fn exits_by_condition(doc: &'a Document, node: Node<'a>) -> bool {
        !node.has_error()
            && !endless(node)
            && (!doc.source(node).contains("break")
                || Self::new(
                    doc,
                    Scope::Method,
                    Steps::new(
                        crate::deferred::budget(Limits::INDEX_FLOW_STEPS),
                        "INDEX_FLOW_STEPS",
                    ),
                )
                .loop_body(node)
                .is_some_and(|b| b.is_empty()))
    }

    // An else replaces the success value; every rescue contributes its own
    // exit (including Nil for an empty arm).
    fn protected_paths(&mut self, node: Node<'a>, tail: bool) -> Option<bool> {
        // Cleanup never supplies the value. Check it first so an unconditional
        // raise suppresses even explicit returns from the protected body.
        if let Some(cleanup) = node.child_by_field_name("ensure") {
            let scope = std::mem::replace(&mut self.scope, Scope::Ensure);
            let outer = self.loop_breaks.take();
            let continues = self.return_paths(Some(cleanup), false)?;
            self.loop_breaks = outer;
            self.scope = scope;
            if !continues {
                return Some(false);
            }
        }
        if node.kind() == "modifier_ensure" {
            return self.return_paths(node.named_child(0), tail);
        }
        let otherwise = node.child_by_field_name("else");
        let mut continues = self.return_paths(
            node.child_by_field_name("body"),
            tail && otherwise.is_none(),
        )?;
        if continues && otherwise.is_some() {
            continues = self.return_paths(otherwise, tail)?;
        }
        for arm in node.children_by_field_name("rescue", &mut node.walk()) {
            continues |= self.return_paths(arm.child_by_field_name("body"), tail)?;
        }
        Some(continues)
    }

    // Add every explicit return plus any reachable tail values. The boolean
    // says whether execution can continue to the following statement.
    fn return_paths(&mut self, node: Option<Node<'a>>, tail: bool) -> Option<bool> {
        self.budget.visit()?;
        let Some(node) = node else {
            if tail {
                self.values.push(None);
            }
            return Some(true);
        };
        match node.kind() {
            "expressions" | "then" => {
                let mut cursor = node.walk();
                let mut statements = node
                    .named_children(&mut cursor)
                    .filter(|n| !n.is_extra())
                    .peekable();
                if statements.peek().is_none() {
                    return self.return_paths(None, tail);
                }
                while let Some(statement) = statements.next() {
                    if !self.return_paths(Some(statement), tail && statements.peek().is_none())? {
                        return Some(false);
                    }
                }
                Some(true)
            }
            // Crystal rejects control transfers out of an ensure. A loop
            // or block nested inside cleanup can still break or skip locally.
            "return" if self.scope == Scope::Ensure => None,
            "next" if self.loop_breaks.is_some() => Some(false),
            "next" | "break" if self.scope == Scope::Ensure && self.loop_breaks.is_none() => {
                crate::syntax::ancestors(node)
                    .take_while(|n| !matches!(n.kind(), "ensure" | "modifier_ensure"))
                    .any(|n| matches!(n.kind(), "block" | "while" | "until"))
                    .then_some(false)
            }
            // A return inside an iterator belongs to the method. Only next
            // and a reachable tail contribute to the value of the block.
            "return" if self.scope != Scope::Method => Some(false),
            "next" | "break" if self.scope != Scope::Block && self.loop_breaks.is_none() => {
                Some(false)
            }
            "return" | "next" | "break" => {
                let args = node.named_child(0);
                let expr = match args {
                    None => None,
                    Some(args) if args.named_child_count() == 1 => args.named_child(0),
                    Some(args) if exit_tuple(args) => Some(args),
                    _ => return None,
                };
                if node.kind() == "break" {
                    self.loop_breaks
                        .as_mut()
                        .unwrap_or(&mut self.breaks)
                        .push(expr);
                } else {
                    self.return_paths(expr, true)?;
                }
                Some(false)
            }
            "if" | "unless" | "elsif" | "conditional" | "modifier_if" | "modifier_unless" => {
                if !self.return_paths(node.child_by_field_name("cond"), false)? {
                    return Some(false);
                }
                let yes = self.return_paths(node.child_by_field_name("then"), tail)?;
                let no = self.return_paths(node.child_by_field_name("else"), tail)?;
                Some(yes || no)
            }
            "case" | "select" => {
                if !self.return_paths(node.child_by_field_name("cond"), false)? {
                    return Some(false);
                }
                // A select without else waits until an arm is ready.
                let mut complete = node.kind() == "select";
                let mut continues = false;
                for arm in node
                    .named_children(&mut node.walk())
                    .filter(|n| matches!(n.kind(), "when" | "in" | "else"))
                {
                    complete |= arm.kind() != "when";
                    continues |= self.return_paths(arm.child_by_field_name("body"), tail)?;
                }
                if !complete && tail {
                    self.values.push(None);
                }
                Some(!complete || continues)
            }
            "else" | "ensure" => self.return_paths(node.child_by_field_name("body"), tail),
            "begin" | "modifier_ensure" => self.protected_paths(node, tail),
            "modifier_rescue" => {
                let success = self.return_paths(node.named_child(0), tail)?;
                let fallback = self.return_paths(node.child_by_field_name("rescue"), tail)?;
                Some(success || fallback)
            }
            "rescue" => None,
            "assign" if tail => {
                let mut cursor = node.walk();
                let mut values = node
                    .children_by_field_name("rhs", &mut cursor)
                    .filter(Node::is_named);
                let rhs = values.next()?;
                if values.next().is_some() {
                    return None;
                }
                self.return_paths(Some(rhs), true)
            }
            _ if raises(self.doc, node) => Some(false),
            // Only blocks can return from the enclosing scope. Looking
            // through a namespace spends the caller's budget on unrelated
            // declarations and cannot establish an exit.
            kind if !tail && kind != "block" && crate::syntax::is_scope(kind) => Some(true),
            "while" | "until" => {
                if !self.return_paths(node.child_by_field_name("cond"), false)? {
                    return Some(false);
                }
                let breaks = self.loop_body(node)?;
                let conditional = !endless(node);
                let continues = conditional || !breaks.is_empty();
                if tail {
                    if conditional {
                        self.values.push(None);
                    }
                    for expr in breaks {
                        self.return_paths(expr, true)?;
                    }
                }
                Some(continues)
            }
            "block" if !tail => {
                if matches!(self.scope, Scope::Method | Scope::Ensure) {
                    let outer = self.loop_breaks.take();
                    self.protected_paths(node, false)?;
                    self.loop_breaks = outer;
                }
                Some(true)
            }
            _ => {
                // Blocks can return from the enclosing method. A proc has its own scope.
                let descend = node.kind() != "proc"
                    && (self.doc.source(node).contains("return")
                        || ((self.loop_breaks.is_some()
                            || matches!(self.scope, Scope::Block | Scope::Ensure))
                            && (self.doc.source(node).contains("next")
                                || self.doc.source(node).contains("break")))
                        || (node.child_by_field_name("block").is_some()
                            && self.doc.source(node).contains('=')));
                if matches!(node.kind(), "assign" | "op_assign") {
                    if descend {
                        self.writes.push(node);
                    } else {
                        self.writes.extend(assignments(node));
                    }
                }
                if descend {
                    for child in node.named_children(&mut node.walk()) {
                        self.return_paths(Some(child), false)?;
                    }
                }
                if tail {
                    // Dot recovery kept the receiver, but its type says
                    // nothing about the result of the unfinished call.
                    if self.doc.text[node.end_byte()..].starts_with('.') {
                        self.incomplete = true;
                    } else {
                        self.values.push(Some(node));
                    }
                }
                Some(true)
            }
        }
    }
}
