use super::{Analysis, Receiver, Summary, returns::Results};
use tree_sitter::Node;

#[derive(Default)]
struct Flow<'a> {
    values: Results,
    writes: Vec<Node<'a>>,
    steps: usize,
}

impl<'a> Analysis<'a> {
    pub(super) fn local_return_hint(&self, method: &super::Declaration) -> Option<Receiver> {
        let start = self.doc.offset(&method.selection.json()["start"])?;
        let name = self
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, start)?;
        let def = name.parent()?;
        if def.kind() != "method_def" || def.child_by_field_name("name")? != name {
            return None;
        }
        self.hint_type(def)
    }

    pub(super) fn inferred_return(&self, method: Node<'a>) -> Option<Receiver> {
        if method.has_error() || method.child_by_field_name("ensure").is_some() {
            return None;
        }
        let body = method.child_by_field_name("body");
        if let Some(body) = body {
            // The parser can recover a dangling dot by substituting a space.
            let end = body
                .named_child(body.named_child_count().saturating_sub(1))
                .unwrap_or(body)
                .end_byte();
            if self.doc.text[end..method.end_byte()]
                .trim_start()
                .starts_with('.')
            {
                return None;
            }
        } else if let Some(params) = method.child_by_field_name("params") {
            // Crystal lowers shorthand parameters to assignments at the start
            // of the body. In an empty method the last assignment is the result.
            if let Some(id) = params
                .named_children(&mut params.walk())
                .filter_map(|p| p.child_by_field_name("name"))
                .filter(|n| matches!(n.kind(), "instance_var" | "class_var"))
                .last()
            {
                return self.hint_type(id.parent()?);
            }
        }

        let mut exits = Flow::default();
        if self.protected_paths(method, true, &mut exits).is_some() {
            let mut ty = exits.values.finish().unwrap_or_else(|| Receiver {
                name: "NoReturn".into(),
                class: false,
            });
            if let Some(name) = ty.name.strip_suffix(".class") {
                ty = Receiver {
                    name: name.to_string(),
                    class: true,
                };
            }
            return Some(ty);
        }

        // A summary can also establish an unannotated getter, or a recursive
        // call with a concrete base case. Match this exact declaration.
        let recv = self.implicit(method);
        let index = self.files.iter().find(|(uri, _)| uri == self.uri)?.1;
        let id = method.child_by_field_name("name")?;
        let declaration = index
            .methods
            .get(&recv.name)?
            .iter()
            .map(|i| &index.declarations[*i])
            .find(|d| {
                d.name == self.doc.source(id)
                    && matches!(&d.ty, Some(Summary::Paths(_) | Summary::NonNilGetter(_)))
                    && d.selection.json() == self.doc.range(id)
            })?;
        self.method_result(&recv, declaration, &mut 24)
    }

    // An else replaces the success value; every rescue contributes its own
    // exit (including Nil for an empty arm). A returning ensure is opaque.
    fn protected_paths(&self, node: Node<'a>, tail: bool, out: &mut Flow<'a>) -> Option<bool> {
        let otherwise = node.child_by_field_name("else");
        let mut continues = self.return_paths(
            node.child_by_field_name("body"),
            tail && otherwise.is_none(),
            out,
        )?;
        if continues && otherwise.is_some() {
            continues = self.return_paths(otherwise, tail, out)?;
        }
        for arm in node.children_by_field_name("rescue", &mut node.walk()) {
            continues |= self.return_paths(arm.child_by_field_name("body"), tail, out)?;
        }
        Some(continues)
    }

    // Add every explicit return plus any reachable tail values. The boolean
    // says whether execution can continue to the following statement.
    fn return_paths(&self, node: Option<Node<'a>>, tail: bool, out: &mut Flow<'a>) -> Option<bool> {
        out.steps += 1;
        if out.steps > 256 {
            return None;
        }
        let Some(node) = node else {
            if tail {
                out.values.add("Nil", false)?;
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
                    return self.return_paths(None, tail, out);
                }
                while let Some(statement) = statements.next() {
                    if !self.return_paths(
                        Some(statement),
                        tail && statements.peek().is_none(),
                        out,
                    )? {
                        return Some(false);
                    }
                }
                Some(true)
            }
            "return" => {
                let args = node.named_child(0);
                let expr = match args {
                    None => None,
                    Some(args) if args.named_child_count() == 1 => args.named_child(0),
                    _ => return None,
                };
                self.return_paths(expr, true, out)?;
                Some(false)
            }
            "if" | "unless" | "elsif" | "conditional" | "modifier_if" | "modifier_unless" => {
                self.return_paths(node.child_by_field_name("cond"), false, out)?;
                let yes = self.return_paths(node.child_by_field_name("then"), tail, out)?;
                let no = self.return_paths(node.child_by_field_name("else"), tail, out)?;
                Some(yes || no)
            }
            "case" => {
                self.return_paths(node.child_by_field_name("cond"), false, out)?;
                let mut complete = false;
                let mut continues = false;
                for arm in node
                    .named_children(&mut node.walk())
                    .filter(|n| matches!(n.kind(), "when" | "in" | "else"))
                {
                    complete |= arm.kind() != "when";
                    continues |= self.return_paths(arm.child_by_field_name("body"), tail, out)?;
                }
                if !complete && tail {
                    out.values.add("Nil", false)?;
                }
                Some(!complete || continues)
            }
            "else" => self.return_paths(node.child_by_field_name("body"), tail, out),
            "begin" if node.child_by_field_name("ensure").is_none() => {
                self.protected_paths(node, tail, out)
            }
            "begin" | "rescue" | "modifier_rescue" => None,
            "assign" if tail => {
                let mut cursor = node.walk();
                let mut values = node
                    .children_by_field_name("rhs", &mut cursor)
                    .filter(Node::is_named);
                let rhs = values.next()?;
                if values.next().is_some() {
                    return None;
                }
                self.return_paths(Some(rhs), true, out)
            }
            "call"
                if node.child_by_field_name("receiver").is_none()
                    && node
                        .child_by_field_name("method")
                        .is_some_and(|m| self.doc.source(m) == "raise") =>
            {
                Some(false)
            }
            "proc" | "method_def" | "macro_def" if !tail => Some(true),
            "block" if !tail => self.return_paths(node.child_by_field_name("body"), false, out),
            _ => {
                // Blocks can return from the enclosing method. A proc has its own scope.
                if matches!(node.kind(), "assign" | "op_assign") {
                    out.writes.push(node);
                }
                if node.kind() != "proc"
                    && (self.doc.source(node).contains("return")
                        || (node.child_by_field_name("block").is_some()
                            && self.doc.source(node).contains('=')))
                {
                    for child in node.named_children(&mut node.walk()) {
                        self.return_paths(Some(child), false, out)?;
                    }
                }
                if tail {
                    if self.doc.text[node.end_byte()..].starts_with('.') {
                        return None;
                    }
                    let value = self.hint_type(node)?;
                    // A conditional write after the nearest lexical binding can
                    // change its type even when the binding itself remains visible.
                    if let Some(id) = self.local(node) {
                        for &write in out
                            .writes
                            .iter()
                            .rev()
                            .take_while(|n| n.start_byte() > id.start_byte())
                        {
                            if write
                                .child_by_field_name("lhs")
                                .is_some_and(|n| self.doc.source(n) == self.doc.source(id))
                                && self.hint_type(write).as_ref() != Some(&value)
                            {
                                return None;
                            }
                        }
                    }
                    let name = if value.class {
                        format!("{}.class", value.name)
                    } else {
                        value.name
                    };
                    out.values.add(&name, false)?;
                }
                Some(true)
            }
        }
    }
}
