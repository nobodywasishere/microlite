//! Inlay type labels belong to the binding or signature, never its uses.
//! Keep inference local to the visible request and share results between
//! labels (a method's tail often points back to a parameter or assignment).
use super::{Analysis, Node, Receiver, ancestors, in_text};
use crate::analysis::unions::UNKNOWN;
use serde_json::{Value, json};

pub(super) fn display(ty: Option<Receiver>) -> String {
    traced_type!(match ty {
        Some(Receiver { name, class }) if !name.is_empty() && name != UNKNOWN => {
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            if class { format!("{name}.class") } else { name }
        }
        _ => UNKNOWN.into(),
    })
}

pub(super) fn parameter(kind: &str) -> bool {
    matches!(
        kind,
        "param" | "block_body_param" | "splat_param" | "double_splat_param" | "block_param"
    )
}

impl<'a> Analysis<'a> {
    pub(super) fn type_label(&self, ty: Option<Receiver>) -> String {
        let name = display(ty);
        if self.compact_unknowns {
            traced_type!(super::unions::compact(name))
        } else {
            name
        }
    }

    pub(super) fn hover_signature(
        &self,
        method: &super::Declaration,
        name: Node<'a>,
        definition: Option<Node<'a>>,
    ) -> String {
        let mut signature = method.signature.clone();
        if let Some(slot) = method.return_slot {
            let ty = if let Some(def) = definition {
                self.hint_type(def)
            } else if method.name == "initialize" && self.doc.source(name) == "new" {
                // .new can navigate to initialize, whose return is ignored.
                None
            } else {
                let call = name
                    .parent()
                    .filter(|p| p.child_by_field_name("method") == Some(name))
                    .unwrap_or(name);
                self.receiver(call, 0)
            };
            if let Some(ty) = ty {
                signature.insert_str(slot as usize, &format!(" : {}", self.type_label(Some(ty))));
            }
        }
        // Only a declaration has the original parameter syntax. Insert
        // right to left so defaults, labels and UTF-8 offsets stay intact.
        if let Some(params) = definition.and_then(|def| def.child_by_field_name("params")) {
            let mut labels = Vec::new();
            for param in params.named_children(&mut params.walk()) {
                if parameter(param.kind())
                    && param.child_by_field_name("type").is_none()
                    && let Some(id) = param.child_by_field_name("name")
                    && self.doc.source(id) != "_"
                    && let Some(offset) = id.end_byte().checked_sub(method.start)
                    && method.signature.is_char_boundary(offset)
                    && let Some(ty) = self.hint_type(param)
                {
                    labels.push((offset, self.type_label(Some(ty))));
                }
            }
            for (offset, label) in labels.into_iter().rev() {
                signature.insert_str(offset, &format!(" : {label}"));
            }
        }
        signature
    }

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
            let label = format!(": {}", self.type_label(ty));
            hints.push((
                id.end_byte(),
                json!({
                    "position": self.doc.range(id)["end"], "label":label,
                    "kind":1, "paddingLeft":true
                }),
            ));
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
            "assign" | "const_assign" | "op_assign"
                if node.child_by_field_name("type").is_none() =>
            {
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
                    } else if id.kind() == "identifier" {
                        self.hint_type(id)
                    } else {
                        self.assignment_type(node, lhs, |rhs| self.hint_type(rhs))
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
                .filter(|d| d.field_restriction || d.kind == 13 && d.ty.is_some())
                .map(|d| (d.owner.as_str(), d.name.as_str()))
                .collect()
        });
        fields.contains(&(self.owner(id).as_str(), self.doc.source(id)))
    }
}
