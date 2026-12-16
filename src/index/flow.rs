//! One bounded walk identifies reachable values for return hints, blocks,
//! and closed-file summaries. None is a real Nil path, e.g. a missing else.
use super::{Document, Node};

pub(crate) struct Flow<'a> {
    doc: &'a Document,
    block: bool,
    budget: usize,
    pub values: Vec<Option<Node<'a>>>,
    pub writes: Vec<Node<'a>>,
}

impl<'a> Flow<'a> {
    fn new(doc: &'a Document, block: bool, budget: usize) -> Self {
        Self {
            doc,
            block,
            budget,
            values: vec![],
            writes: vec![],
        }
    }

    pub fn exits(doc: &'a Document, node: Node<'a>) -> bool {
        Self::new(doc, false, 64).return_paths(Some(node), false) == Some(false)
    }

    pub fn collect(doc: &'a Document, node: Node<'a>, budget: usize) -> Option<Self> {
        if node.has_error() || node.child_by_field_name("ensure").is_some() {
            return None;
        }
        let mut paths = Self::new(doc, node.kind() == "block", budget);
        paths.protected_paths(node, true)?;
        Some(paths)
    }

    // An else replaces the success value; every rescue contributes its own
    // exit (including Nil for an empty arm). A returning ensure is opaque.
    fn protected_paths(&mut self, node: Node<'a>, tail: bool) -> Option<bool> {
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
        self.budget = self.budget.checked_sub(1)?;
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
            // A return inside an iterator belongs to the method. Only next
            // and a reachable tail contribute to the value of the block.
            "return" if self.block => Some(false),
            "next" | "break" if !self.block => Some(false),
            "break" => None,
            "return" | "next" => {
                let args = node.named_child(0);
                let expr = match args {
                    None => None,
                    Some(args) if args.named_child_count() == 1 => args.named_child(0),
                    _ => return None,
                };
                self.return_paths(expr, true)?;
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
            "case" => {
                if !self.return_paths(node.child_by_field_name("cond"), false)? {
                    return Some(false);
                }
                let mut complete = false;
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
            "else" => self.return_paths(node.child_by_field_name("body"), tail),
            "begin" if node.child_by_field_name("ensure").is_none() => {
                self.protected_paths(node, tail)
            }
            "modifier_rescue" => {
                let success = self.return_paths(node.named_child(0), tail)?;
                let fallback = self.return_paths(node.child_by_field_name("rescue"), tail)?;
                Some(success || fallback)
            }
            "begin" | "rescue" | "modifier_ensure" => None,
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
            "identifier" if self.doc.source(node) == "raise" => Some(false),
            "call"
                if node.child_by_field_name("receiver").is_none()
                    && node
                        .child_by_field_name("method")
                        .is_some_and(|m| self.doc.source(m) == "raise") =>
            {
                Some(false)
            }
            "proc" | "method_def" | "macro_def" if !tail => Some(true),
            "block" if self.block => Some(true),
            "block" if !tail => self.return_paths(node.child_by_field_name("body"), false),
            _ => {
                // Blocks can return from the enclosing method. A proc has its own scope.
                if matches!(node.kind(), "assign" | "op_assign") {
                    self.writes.push(node);
                }
                if node.kind() != "proc"
                    && (self.doc.source(node).contains("return")
                        || (self.block
                            && (self.doc.source(node).contains("next")
                                || self.doc.source(node).contains("break")))
                        || (node.child_by_field_name("block").is_some()
                            && self.doc.source(node).contains('=')))
                {
                    for child in node.named_children(&mut node.walk()) {
                        self.return_paths(Some(child), false)?;
                    }
                }
                if tail {
                    if self.doc.text[node.end_byte()..].starts_with('.') {
                        return None;
                    }
                    self.values.push(Some(node));
                }
                Some(true)
            }
        }
    }
}
