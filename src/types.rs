mod arena;
mod reference;
pub use reference::TypeRef;
pub(crate) mod generics;
pub(crate) mod numbers;
pub(crate) mod parse;
mod paths;
pub(crate) use paths::{Interner, PathId};
pub(crate) mod unions;
use tree_sitter::Node;
use unions::UNKNOWN;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Receiver {
    pub(crate) name: TypeRef,
    pub(crate) class: bool,
}

impl Interner {
    pub(crate) fn instance(&self, name: &str) -> Receiver {
        Receiver {
            name: self.typed(name),
            class: false,
        }
    }

    pub(crate) fn class(&self, name: &str) -> Receiver {
        Receiver {
            name: self.typed(name),
            class: true,
        }
    }
}

pub(crate) fn display(ty: Option<Receiver>) -> String {
    traced_type!(match ty {
        Some(Receiver { name, class }) if !name.is_empty() && name != UNKNOWN => {
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            if class { format!("{name}.class") } else { name }
        }
        _ => UNKNOWN.into(),
    })
}

// Share the same joins between live hints and closed-file summaries.
pub(crate) fn collection_literal<'a>(
    paths: &Interner,
    expr: Node<'a>,
    mut infer: impl FnMut(Node<'a>) -> Option<Receiver>,
) -> Option<String> {
    if !(1..=32).contains(&expr.named_child_count()) {
        return None;
    }
    if expr.kind() == "range" {
        // Omitted endpoints are Nil. An endpoint with no inferred type is unknown.
        let mut endpoint = |field| match expr.child_by_field_name(field) {
            Some(node) => display(infer(node)),
            None => "Nil".to_owned(),
        };
        return Some(format!("Range({}, {})", endpoint("begin"), endpoint("end")));
    }
    let mut keys = unions::Results::new(paths);
    let mut values = unions::Results::new(paths);
    for child in expr
        .named_children(&mut expr.walk())
        .filter(|n| !n.is_extra())
    {
        if expr.kind() == "hash" {
            if child.kind() != "hash_entry" {
                return None;
            }
            keys.add_type(infer(child.named_child(0)?))?;
            values.add_type(infer(child.named_child(1)?))?;
        } else {
            values.add_type(infer(child))?;
        }
    }
    let values = values.name().unwrap_or_else(|| UNKNOWN.into());
    if expr.kind() == "hash" {
        let keys = keys.name().unwrap_or_else(|| UNKNOWN.into());
        Some(format!("Hash({keys}, {values})"))
    } else {
        Some(format!("Array({values})"))
    }
}
