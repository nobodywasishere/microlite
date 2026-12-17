//! Each immutable analysis snapshot gives every expression one type slot.
//! A change of tree, imports, macro expansion or target starts a fresh query.
//! Indexed method summaries survive independently with their source files.
use super::{
    Analysis, Node, Receiver, conditions, declared_type,
    hints::{display, parameter},
    literal_type,
    unions::{self, UNKNOWN},
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

#[derive(Default)]
pub(super) struct Inference {
    pub(super) depth: Cell<u8>,
    slots: RefCell<HashMap<usize, Option<Rc<Receiver>>>>,
    types: RefCell<HashSet<Rc<Receiver>>>,
    summaries: RefCell<Vec<Frame>>,
}

// Only detached summaries are shared here. An application with actual
// arguments or a block has its own bindings. Declarations come from the
// immutable indexes of this analysis and are compared by identity only.
struct Frame {
    declaration: *const super::Declaration,
    target: Rc<Receiver>,
    value: Receiver,
    recursive: bool,
}

impl Inference {
    pub(super) fn summary(
        &self,
        target: &Receiver,
        declaration: &super::Declaration,
        budget: &mut u8,
        mut evaluate: impl FnMut(&mut u8) -> Option<Receiver>,
    ) -> Option<Receiver> {
        if let Some(frame) = self
            .summaries
            .borrow_mut()
            .iter_mut()
            .find(|f| std::ptr::eq(f.declaration, declaration) && f.target.as_ref() == target)
        {
            frame.recursive = true;
            return Some(frame.value.clone());
        }

        // A cycle initially contributes no exits. Re-evaluate only the
        // component whose result fed back into itself. Unrelated unresolved
        // paths still contribute '_'. Growing types share the caller's fuel.
        let mut frame = Frame {
            declaration,
            target: self.intern(target.clone()),
            value: Receiver::from_member("NoReturn"),
            recursive: false,
        };
        loop {
            *budget = budget.checked_sub(1)?;
            self.summaries.borrow_mut().push(frame);
            let next = evaluate(budget);
            frame = self.summaries.borrow_mut().pop().unwrap();
            let next = next?;
            // An ungrounded cycle never supplies evidence for its own
            // type. The seed must not escape as a proven NoReturn.
            if frame.recursive && next.name == "NoReturn" {
                return None;
            }
            if !frame.recursive || next == frame.value {
                return Some(next);
            }
            if *budget == 0 {
                let mut partial = unions::Results::default();
                partial.add_type(Some(next))?;
                partial.add(UNKNOWN, false)?;
                return partial.finish();
            }
            frame.value = next;
            frame.recursive = false;
        }
    }

    fn intern(&self, ty: Receiver) -> Rc<Receiver> {
        let mut types = self.types.borrow_mut();
        if let Some(existing) = types.get(&ty) {
            return existing.clone();
        }
        let id = Rc::new(ty);
        types.insert(id.clone());
        id
    }
}

impl<'a> Analysis<'a> {
    pub(super) fn hint_type(&self, expr: Node<'a>) -> Option<Receiver> {
        self.receiver(expr, 0)
    }

    pub(crate) fn receiver(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        let query = &self.inference;
        let previous = query.depth.get();
        let depth = previous.max(depth);
        if expr.is_missing() || depth >= 24 {
            return None;
        }
        if let Some(ty) = query.slots.borrow().get(&expr.id()) {
            return ty.as_deref().cloned();
        }
        // A back edge is unresolved until the enclosing query completes.
        query.slots.borrow_mut().insert(expr.id(), None);
        query.depth.set(depth + 1);
        let ty = self
            .expression(expr, depth)
            .filter(|ty| ty.name.len() <= 4096);
        query.depth.set(previous);
        if let Some(ty) = &ty {
            query
                .slots
                .borrow_mut()
                .insert(expr.id(), Some(query.intern(ty.clone())));
        }
        ty
    }

    fn expression(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        let value = |name: String| Some(Receiver { name, class: false });
        let infer = |node| self.hint_type(node);
        let next = |node| infer(node).map(|t| display(Some(t)));
        match expr.kind() {
            "yield" => self.template_yield_type(expr),
            "constant" => {
                let name = self.resolve_type(expr, self.doc.source(expr));
                for (_, index) in self.contributing(&name) {
                    if let Some(ids) = index.constants.get(&name)
                        && let Some(d) = ids
                            .iter()
                            .map(|i| &index.declarations[*i])
                            .find(|d| !d.is_type())
                    {
                        if d.kind == 22 {
                            return value(d.owner.clone());
                        }
                        return self.method_result(&self.implicit(expr), d, &mut (24 - depth));
                    }
                }
                Some(Receiver { name, class: true })
            }
            "generic_instance_type" => Some(Receiver {
                name: self.resolve_type(expr, self.doc.source(expr)),
                class: true,
            }),
            "self" => Some(self.implicit(expr)),
            "pointerof" => {
                let var = expr.named_child(0)?;
                if !matches!(
                    var.kind(),
                    "identifier" | "instance_var" | "class_var" | "constant"
                ) || (var.kind() == "identifier" && self.local(var).is_none())
                {
                    return None;
                }
                let inner = match self.hint_type(var) {
                    Some(ty) if ty.class => return None,
                    Some(ty) => ty.name,
                    None => UNKNOWN.into(),
                };
                value(format!("Pointer({inner})"))
            }
            "uninitialized_var" => {
                value(self.resolve_type(expr, self.doc.source(expr.named_child(0)?)))
            }
            "identifier" | "instance_var" | "class_var" => {
                let binding = self.binding(expr, self.doc.source(expr));
                let narrow = |recv| self.narrow(binding, expr, recv);
                let Some(id) = binding else {
                    if expr.kind() == "identifier"
                        && let Some(frame) = &self.expansion
                        && let Some(value) = (frame.lookup)(self.doc.source(expr))
                    {
                        return narrow(value);
                    }
                    if self.captured(expr) {
                        return narrow(self.capture_type(self.doc.source(expr)).and_then(value));
                    }
                    if expr.kind() == "identifier" {
                        if let Some(local) = self.injected(expr) {
                            return local.ty;
                        }
                        return self.call_result(expr, depth);
                    }
                    let owner = self.implicit(expr);
                    if owner.class {
                        return None;
                    }
                    return self.field_type(&owner, self.doc.source(expr));
                };
                if let Some(root) = conditions::joined_at(id, expr) {
                    return narrow(self.joined_type(root, id, depth));
                }
                let def = id.parent()?;
                if let Some(ty) = declared_type(self.doc, def).filter(|&ty| ty != UNKNOWN) {
                    return narrow(value(self.resolve_type(expr, ty)));
                }
                if parameter(def.kind()) {
                    return narrow(infer(def));
                }
                if def.kind() == "rescue" {
                    return value("Exception".into());
                }
                narrow(self.assignment_type(def, id, infer))
            }
            "call"
                if expr.child_by_field_name("receiver").is_some()
                    && expr.child_by_field_name("method").is_some_and(|m| {
                        matches!(self.doc.source(m), "is_a?" | "nil?" | "responds_to?")
                    }) =>
            {
                value("Bool".into())
            }
            "call"
                if expr
                    .child_by_field_name("method")
                    .is_some_and(|m| matches!(self.doc.source(m), "as" | "as?")) =>
            {
                let ty = expr.child_by_field_name("arguments")?.named_child(0)?;
                let name = self.resolve_type(expr, self.doc.source(ty));
                if self.doc.source(expr.child_by_field_name("method")?) == "as?" {
                    return value(unions::optional(&name)?);
                }
                value(name)
            }
            "macro_expression" | "macro_begin" | "macro_if" | "macro_unless" | "macro_for" => {
                self.expanded_result(expr, None, depth)
            }
            "method_def" => self.inferred_return(expr),
            kind if parameter(kind) => {
                if let Some(ty) = declared_type(self.doc, expr).filter(|&ty| ty != UNKNOWN) {
                    return value(self.resolve_type(expr, ty));
                }
                self.hint_parameter(expr)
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
            "expressions" | "then" | "else" => {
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
            "or" | "and" | "op_assign" => {
                let and = match expr.kind() {
                    "op_assign" => crate::index::logical_assignment(self.doc, expr)?,
                    kind => kind == "and",
                };
                let (left, right) = super::conditions::operands(expr)?;
                let lhs = infer(left);
                if matches!(left.kind(), "true" | "false" | "nil") {
                    return if and == (left.kind() == "true") {
                        infer(right)
                    } else {
                        lhs
                    };
                }
                super::unions::logical(lhs, and, || infer(right))
            }
            "if" | "unless" | "elsif" | "conditional" | "case" | "begin" | "modifier_rescue"
            | "modifier_ensure" | "modifier_if" | "modifier_unless" | "while" | "until" => {
                self.block_result(expr)
            }
            "array" | "hash" | "range" => value(self.collection_literal(expr)?),
            kind if matches!(kind, "tuple" | "named_tuple")
                || crate::index::flow::exit_tuple(expr) =>
            {
                if expr.named_child_count() > 32 {
                    return None;
                }
                let mut parts = Vec::new();
                for child in expr
                    .named_children(&mut expr.walk())
                    .filter(|n| !n.is_extra())
                {
                    let part = if child.kind() == "named_expr" {
                        format!(
                            "{}: {}",
                            self.doc.source(child.child_by_field_name("name")?),
                            display(infer(child.named_child(1)?))
                        )
                    } else {
                        display(infer(child))
                    };
                    parts.push(part);
                }
                value(format!("{{{}}}", parts.join(", ")))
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
            "not" => value("Bool".into()),
            "call" => {
                let method = self.doc.source(expr.child_by_field_name("method")?);
                if let Some(ty) = self.call_result(expr, depth) {
                    return Some(ty);
                }
                let obj = expr.child_by_field_name("receiver")?;
                let arg = expr.child_by_field_name("arguments")?.named_child(0)?;
                let (lhs, rhs) = (next(obj)?, next(arg)?);
                if matches!(method, "==" | "!=" | "<" | "<=" | ">" | ">=") && lhs == rhs {
                    return value("Bool".into());
                }
                if method == "+" && lhs == "String" && lhs == rhs {
                    return value(lhs);
                }
                value(super::numbers::arithmetic(&lhs, method, &rhs)?.into())
            }
            "index_call" | "assign_call" | "implicit_object_call" => self.call_result(expr, depth),
            _ => value(literal_type(self.doc, expr)?.into()),
        }
    }
}
