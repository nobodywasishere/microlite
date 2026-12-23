//! Inlay type labels belong to the binding or signature, never its uses.
//! Keep inference local to the visible request and share results between
//! labels (a method's tail often points back to a parameter or assignment).
use super::{Ctx, Node, Receiver, ancestors, in_text};
use crate::parameters::{HintLabel, InlayHint};
use crate::types::display;
use microlite_types::traced_type;

pub fn parameter(kind: &str) -> bool {
    matches!(
        kind,
        "param" | "block_body_param" | "splat_param" | "double_splat_param" | "block_param"
    )
}

impl<'a> Ctx<'a> {
    pub fn type_label(&self, ty: Option<Receiver>) -> String {
        let name = display(ty);
        if self.options.compact_unknowns {
            traced_type!(super::unions::compact(name))
        } else {
            name
        }
    }

    fn initializer_type(&self, assignment: Node<'a>) -> Option<String> {
        let rhs = assignment.child_by_field_name("rhs")?;
        if rhs.has_error() {
            return None;
        }
        match rhs.kind() {
            "call" => {
                let receiver = rhs.child_by_field_name("receiver")?;
                if matches!(receiver.kind(), "constant" | "generic_instance_type") {
                    self.type_expression(receiver)
                } else {
                    None
                }
            }
            "array" if rhs.child(1)?.kind() == "]" => self.collection_literal(rhs),
            "hash" if rhs.child(1)?.kind() == "}" => self.collection_literal(rhs),
            _ => None,
        }
    }

    /// Whether the initializer already shows the hinted type: a type it
    /// spells out, or a named tuple literal and its keys.
    fn explicit_initializer(&self, node: Node<'a>, ty: &Receiver) -> bool {
        matches!(node.kind(), "assign" | "const_assign")
            && !ty.class
            && (matches!(
                &*super::unions::members(&ty.name),
                [only] if super::generics::base(only) == "NamedTuple"
            ) && node
                .child_by_field_name("rhs")
                .is_some_and(|rhs| rhs.kind() == "named_tuple")
                || self.initializer_type(node).as_deref() == Some(ty.name.as_str()))
    }

    pub fn type_hints_for(
        &self,
        node: Node<'a>,
        start: usize,
        end: usize,
        hints: &mut Vec<InlayHint>,
    ) {
        let binding_visible = |id: Node| {
            let byte = id.end_byte();
            (start..end).contains(&byte)
                && !id.is_missing()
                && !id.is_error()
                && id.start_byte() < id.end_byte()
                && self.doc.source(id) != "_"
                && !in_text(id)
                && self.doc.in_code(id.start_byte())
        };
        // Inline compile-time statements are evaluated as macro ASTs, not
        // runtime Crystal values. Use the same evidence as macro hover, and
        // never fall through to the runtime hint path for these bindings.
        if (node.kind() == "assign" || parameter(node.kind()))
            && self.doc.macro_context(node)
            && ancestors(node).any(|n| match n.kind() {
                "macro_statement" => true,
                "macro_if" | "macro_elsif" | "macro_unless" | "macro_for" => n
                    .child_by_field_name("cond")
                    .is_some_and(|cond| cond.byte_range().contains(&node.start_byte())),
                _ => false,
            })
        {
            let mut add = |id: Node<'a>| {
                if id.kind() == "identifier"
                    && binding_visible(id)
                    && let Some(ty) = self.macro_local_type(id)
                {
                    hints.push(InlayHint {
                        position: self.doc.span(id).end,
                        label: HintLabel::Type(ty),
                    });
                }
            };
            match node.kind() {
                "assign" => {
                    for lhs in node
                        .children_by_field_name("lhs", &mut node.walk())
                        .filter(Node::is_named)
                    {
                        let id = crate::index::flow::write_target(lhs);
                        if id.kind() == "identifier"
                            && binding_visible(id)
                            && !self
                                .bindings(id, id.start_byte())
                                .iter()
                                .any(|prior| self.doc.source(*prior) == self.doc.source(id))
                        {
                            add(id);
                        }
                    }
                }
                kind if parameter(kind) && node.child_by_field_name("type").is_none() => {
                    if let Some(id) = node.child_by_field_name("name") {
                        add(id);
                    }
                }
                _ => {}
            }
            return;
        }
        let visible = |id: Node| {
            binding_visible(id)
                && !ancestors(id).any(|n| {
                    matches!(
                        n.kind(),
                        "macro_def"
                            | "macro_expression"
                            | "macro_statement"
                            | "macro_var"
                            | "macro_for"
                    )
                })
        };
        let mut add = |id: Node, ty: Option<Receiver>| {
            hints.push(InlayHint {
                position: self.doc.span(id).end,
                label: if ty
                    .as_ref()
                    .is_some_and(|inferred| self.explicit_initializer(node, inferred))
                {
                    HintLabel::Compact
                } else {
                    // Named tuples repeat every key. Hover still shows them.
                    let label = self.type_label(ty);
                    HintLabel::Type(
                        microlite_types::parse::without_named_tuple_keys(&label).unwrap_or(label),
                    )
                },
            });
        };
        match node.kind() {
            "method_def" | "abstract_method_def" | "ERROR"
                if node.child_by_field_name("type").is_none()
                    && (!node.is_error() || node.child(0).is_some_and(|n| n.kind() == "def")) =>
            {
                // ERROR nodes can retain field labels on the child cursor
                // even when child_by_field_name is unavailable.
                let field = |key| {
                    node.children(&mut node.walk())
                        .enumerate()
                        .find(|(i, _)| node.field_name_for_child(*i as u32) == Some(key))
                        .map(|(_, n)| n)
                };
                if node.is_error() && field("type").is_some() {
                    return;
                }
                let Some(name) = node.child_by_field_name("name").or_else(|| field("name")) else {
                    return;
                };
                // The last assignment in an initializer is not the result of .new.
                if self.doc.source(name) == "initialize" && field("class").is_none() {
                    return;
                }
                let Some(anchor) = crate::index::return_anchor(node, name) else {
                    return;
                };
                if visible(anchor) && !name.is_missing() {
                    let ty = match node.kind() {
                        "method_def" => self.hint_type(node),
                        "ERROR" => self.block_result(node),
                        _ => None,
                    };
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
                    add(id, Some(self.paths.instance("Exception")));
                }
            }
            "out" => {
                if let Some(id) = node.named_child(0)
                    && id.kind() == "identifier"
                    && visible(id)
                    && !self
                        .bindings(id, id.start_byte())
                        .iter()
                        .any(|&prior| self.doc.source(prior) == self.doc.source(id))
                {
                    add(id, self.hint_type(id));
                }
            }
            "assign" | "const_assign" | "op_assign"
                if node.child_by_field_name("type").is_none() =>
            {
                for lhs in node
                    .children_by_field_name("lhs", &mut node.walk())
                    .filter(Node::is_named)
                {
                    let id = crate::index::flow::write_target(lhs);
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
                    let ty = if id.kind() == "constant" {
                        self.assignment_type(node, id, |rhs| self.hint_type(rhs))
                    } else if node.kind() == "op_assign" && id.kind() == "identifier" {
                        None
                    } else {
                        self.assigned_type(id)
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
        let fields = self.queries.typed_fields.get_or_init(|| {
            self.program
                .files
                .iter()
                .flat_map(|(_, index)| &index.declarations)
                .filter(|d| d.field_restriction)
                .map(|d| (d.owner(), d.name.as_str()))
                .collect()
        });
        fields.contains(&(self.owner(id).as_str(), self.doc.source(id)))
    }
}
