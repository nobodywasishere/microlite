//! Inlay type labels belong to the binding or signature, never its uses.
//! Keep inference local to the visible request and share results between
//! labels (a method's tail often points back to a parameter or assignment).
use super::{Analysis, Node, Receiver, ancestors, declared_type, in_text, returns::Results};
use serde_json::{Value, json};

fn display(ty: Option<Receiver>) -> String {
    match ty {
        Some(Receiver { name, class }) if !name.is_empty() && name != "_" => {
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            if class { format!("{name}.class") } else { name }
        }
        _ => "?".into(),
    }
}

fn parameter(kind: &str) -> bool {
    matches!(
        kind,
        "param" | "block_body_param" | "splat_param" | "double_splat_param" | "block_param"
    )
}

impl<'a> Analysis<'a> {
    pub(crate) fn type_hints_for(
        &self,
        node: Node<'a>,
        start: usize,
        end: usize,
        hints: &mut Vec<(usize, Value)>,
    ) {
        let visible = |id: Node| {
            let byte = id.end_byte();
            (start..end).contains(&byte)
                && !id.is_missing()
                && !id.is_error()
                && id.start_byte() < id.end_byte()
                && self.doc.source(id) != "_"
                && !in_text(id)
                && self.doc.in_code(id.start_byte())
                && !ancestors(id).any(|n| {
                    matches!(
                        n.kind(),
                        "macro_def" | "macro_expression" | "macro_var" | "macro_for"
                    )
                })
        };
        let mut add = |id: Node, ty: Option<Receiver>| {
            let label = format!(": {}", display(ty));
            hints.push((
                id.end_byte(),
                json!({
                    "position": self.doc.range(id)["end"], "label":label,
                    "kind":1, "paddingLeft":true
                }),
            ));
        };
        match node.kind() {
            "method_def" | "abstract_method_def" if node.child_by_field_name("type").is_none() => {
                // Empty () has no param_list. Inspect only direct children
                // so parentheses in a default or in the body cannot win.
                let Some(name) = node.child_by_field_name("name") else {
                    return;
                };
                let mut anchor = name;
                if name.next_sibling().is_some_and(|next| next.kind() == "(") {
                    let Some(close) = node.children(&mut node.walk()).find(|n| n.kind() == ")")
                    else {
                        return;
                    };
                    anchor = close;
                }
                if visible(anchor) && !name.is_missing() {
                    let ty = (node.kind() == "method_def")
                        .then(|| self.hint_type(node))
                        .flatten();
                    add(anchor, ty);
                }
            }
            kind if parameter(kind) && node.child_by_field_name("type").is_none() => {
                if let Some(id) = node.child_by_field_name("name").filter(|id| visible(*id)) {
                    add(id, self.hint_type(node));
                }
            }
            "rescue" if node.child_by_field_name("type").is_none() => {
                if let Some(id) = node
                    .child_by_field_name("variable")
                    .filter(|id| visible(*id))
                {
                    add(
                        id,
                        Some(Receiver {
                            name: "Exception".into(),
                            class: false,
                        }),
                    );
                }
            }
            "out" => {
                if let Some(id) = node.named_child(0)
                    && id.kind() == "identifier"
                    && visible(id)
                    && self.binding(id, self.doc.source(id)).is_none()
                {
                    add(id, None);
                }
            }
            "assign" | "const_assign" | "op_assign" => {
                for lhs in node
                    .children_by_field_name("lhs", &mut node.walk())
                    .filter(Node::is_named)
                {
                    let id = if lhs.kind() == "splat" {
                        lhs.named_child(0).unwrap_or(lhs)
                    } else {
                        lhs
                    };
                    if !matches!(
                        id.kind(),
                        "identifier" | "instance_var" | "class_var" | "constant"
                    ) || !visible(id)
                    {
                        continue;
                    }
                    let name = self.doc.source(id);
                    if id.kind() != "constant"
                        && self
                            .bindings(id, id.start_byte())
                            .iter()
                            .any(|n| self.doc.source(*n) == name)
                    {
                        continue;
                    }
                    if matches!(id.kind(), "instance_var" | "class_var") && self.typed_field(id) {
                        continue;
                    }
                    let ty = if node.kind() == "op_assign" || lhs.kind() == "splat" {
                        None
                    } else {
                        self.assignment_hint(node, lhs)
                    };
                    add(id, ty);
                }
            }
            "call" if node.child_by_field_name("receiver").is_none() => {
                let Some(method) = node.child_by_field_name("method") else {
                    return;
                };
                if !matches!(
                    self.doc
                        .source(method)
                        .trim_start_matches("class_")
                        .trim_end_matches(['!', '?']),
                    "getter" | "setter" | "property"
                ) {
                    return;
                }
                let Some(args) = node.child_by_field_name("arguments") else {
                    return;
                };
                for id in args.named_children(&mut args.walk()) {
                    if matches!(id.kind(), "identifier" | "symbol") && visible(id) {
                        let name = self.doc.source(id).trim_start_matches(':');
                        let ty = self.field_type(&self.implicit(id), &format!("@{name}"));
                        add(id, ty);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn typed_field(&self, id: Node) -> bool {
        let fields = self.typed_fields.get_or_init(|| {
            self.files
                .iter()
                .flat_map(|(_, index)| &index.declarations)
                .filter(|d| matches!(d.kind, 8 | 13) && !d.generated && d.ty.is_some())
                .map(|d| (d.owner.as_str(), d.name.as_str()))
                .collect()
        });
        fields.contains(&(self.owner(id).as_str(), self.doc.source(id)))
    }

    fn assignment_hint(&self, assign: Node<'a>, id: Node<'a>) -> Option<Receiver> {
        let lhs = assign
            .children_by_field_name("lhs", &mut assign.walk())
            .filter(Node::is_named)
            .collect::<Vec<_>>();
        let pos = lhs.iter().position(|n| *n == id)?;
        let rhs = assign
            .children_by_field_name("rhs", &mut assign.walk())
            .filter(Node::is_named)
            .collect::<Vec<_>>();
        if lhs.len() == rhs.len() {
            return self.hint_type(rhs[pos]);
        }
        if let [tuple] = rhs.as_slice()
            && matches!(tuple.kind(), "tuple" | "array")
            && tuple.named_child_count() == lhs.len()
        {
            return self.hint_type(tuple.named_child(pos)?);
        }
        None
    }

    pub(super) fn hint_type(&self, expr: Node<'a>) -> Option<Receiver> {
        let depth = self.hint_depth.get();
        if depth >= 24 || expr.is_missing() || expr.has_error() {
            return None;
        }
        if let Some(ty) = self.hint_types.borrow().get(&expr.id()) {
            return ty.clone();
        }
        self.hint_types.borrow_mut().insert(expr.id(), None);
        self.hint_depth.set(depth + 1);
        let ty = self.expression_hint(expr, depth);
        self.hint_depth.set(depth);
        self.hint_types.borrow_mut().insert(expr.id(), ty.clone());
        ty
    }

    fn expression_hint(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        let value = |name: String| Some(Receiver { name, class: false });
        let infer = |node| self.hint_type(node);
        let next = |node| infer(node).map(|t| display(Some(t)));
        match expr.kind() {
            "method_def" => self.inferred_return(expr),
            kind if parameter(kind) => {
                if let Some(ty) = declared_type(self.doc, expr) {
                    return value(self.resolve_type(expr, ty));
                }
                self.hint_parameter(expr)
            }
            "identifier" | "instance_var" | "class_var" => {
                if let Some(id) = self.binding(expr, self.doc.source(expr)) {
                    let def = id.parent()?;
                    let mut ty = match def.kind() {
                        kind if parameter(kind) => infer(def)?,
                        "assign" => self.assignment_hint(def, id)?,
                        "rescue" if declared_type(self.doc, def).is_none() => {
                            return value("Exception".into());
                        }
                        _ => return self.receiver(expr, depth),
                    };
                    if ty.name.ends_with('?') && self.guarded(id, expr) {
                        ty.name.pop();
                    }
                    return Some(ty);
                }
                self.receiver(expr, depth)
            }
            "constant" => {
                let path = self.resolve_type(expr, self.doc.source(expr));
                let d = self.files.iter().find_map(|(_, index)| {
                    let id = index.constants.get(&path)?.first()?;
                    Some(&index.declarations[*id])
                })?;
                if d.is_type() {
                    return Some(Receiver {
                        name: path,
                        class: true,
                    });
                }
                if d.kind == 22 {
                    return value(d.owner.clone());
                }
                self.method_result(&self.implicit(expr), d, &mut (24 - depth))
            }
            "assign" | "const_assign" => {
                let mut cursor = expr.walk();
                let mut rhs = expr
                    .children_by_field_name("rhs", &mut cursor)
                    .filter(Node::is_named);
                let first = rhs.next()?;
                if rhs.next().is_some() {
                    return None;
                }
                infer(first)
            }
            "expressions" | "then" | "else" | "begin" => {
                // A sequence evaluates to its last expression.
                if expr.child_by_field_name("rescue").is_some() {
                    return None;
                }
                infer(
                    expr.named_children(&mut expr.walk())
                        .filter(|n| !n.is_extra())
                        .last()?,
                )
            }
            "if" | "unless" | "elsif" | "conditional" => {
                let yes = infer(expr.child_by_field_name("then")?)?;
                let no = match expr.child_by_field_name("else") {
                    Some(n) => infer(n)?,
                    None => Receiver {
                        name: "Nil".into(),
                        class: false,
                    },
                };
                if yes == no {
                    return Some(yes);
                }
                if yes.class || no.class {
                    return None;
                }
                let mut result = Results::default();
                result.add(&yes.name, false)?;
                result.add(&no.name, false)?;
                result.finish()
            }
            "array" | "hash" | "tuple" | "named_tuple" => {
                let annotation = |field| {
                    let ty = expr
                        .children_by_field_name(field, &mut expr.walk())
                        .find(Node::is_named)?;
                    Some(self.resolve_type(expr, self.doc.source(ty)))
                };
                if let Some(ty) = annotation("of") {
                    return value(format!("Array({ty})"));
                }
                if let Some(k) = annotation("of_key") {
                    return value(format!("Hash({k}, {})", annotation("of_value")?));
                }
                if expr.named_child_count() > 32 {
                    return None;
                }
                let mut parts = Vec::new();
                for child in expr
                    .named_children(&mut expr.walk())
                    .filter(|n| !n.is_extra())
                {
                    let part = match child.kind() {
                        "hash_entry" => format!(
                            "{}, {}",
                            next(child.named_child(0)?)?,
                            next(child.named_child(1)?)?
                        ),
                        "named_expr" => format!(
                            "{}: {}",
                            self.doc.source(child.child_by_field_name("name")?),
                            next(child.named_child(1)?)?
                        ),
                        _ => next(child)?,
                    };
                    parts.push(part);
                }
                if matches!(expr.kind(), "array" | "hash") {
                    let first = parts.first()?;
                    if parts.iter().any(|s| s != first) {
                        return None;
                    }
                    let container = if expr.kind() == "array" {
                        "Array"
                    } else {
                        "Hash"
                    };
                    value(format!("{container}({first})"))
                } else {
                    value(format!("{{{}}}", parts.join(", ")))
                }
            }
            "range" => {
                let first = next(expr.child_by_field_name("begin")?)?;
                let last = next(expr.child_by_field_name("end")?)?;
                value(format!("Range({first}, {last})"))
            }
            "proc" => {
                let mut types = Vec::new();
                if let Some(params) = expr.child_by_field_name("params") {
                    for p in params
                        .named_children(&mut params.walk())
                        .filter(|p| !p.is_extra())
                    {
                        types.push(next(p)?);
                    }
                }
                let body = expr
                    .child_by_field_name("block")?
                    .child_by_field_name("body")?;
                types.push(next(body)?);
                value(format!("Proc({})", types.join(", ")))
            }
            "uninitialized_var" => {
                value(self.resolve_type(expr, self.doc.source(expr.named_child(0)?)))
            }
            "not" => value("Bool".into()),
            "call" => {
                let method = self.doc.source(expr.child_by_field_name("method")?);
                if matches!(method, "as" | "as?") {
                    let ty = expr.child_by_field_name("arguments")?.named_child(0)?;
                    let mut name = self.resolve_type(expr, self.doc.source(ty));
                    if method == "as?" && !name.ends_with('?') {
                        name.push('?');
                    }
                    return value(name);
                }
                if let Some(ty) = self.receiver(expr, depth) {
                    return Some(ty);
                }
                let obj = expr.child_by_field_name("receiver")?;
                let arg = expr.child_by_field_name("arguments")?.named_child(0)?;
                let lhs = next(obj)?;
                if matches!(method, "==" | "!=" | "<" | "<=" | ">" | ">=") && lhs == next(arg)? {
                    return value("Bool".into());
                }
                if matches!(method, "+" | "-" | "*" | "%" | "//")
                    && matches!(
                        lhs.as_str(),
                        "Int8"
                            | "Int16"
                            | "Int32"
                            | "Int64"
                            | "Int128"
                            | "UInt8"
                            | "UInt16"
                            | "UInt32"
                            | "UInt64"
                            | "UInt128"
                            | "Float32"
                            | "Float64"
                            | "String"
                    )
                    && lhs == next(arg)?
                    && (lhs != "String" || method == "+")
                {
                    return value(lhs);
                }
                None
            }
            _ => self.receiver(expr, depth),
        }
    }
}
