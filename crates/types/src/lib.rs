#[cfg(feature = "trace-types")]
pub mod type_trace;

// Keep each probe at the producer. Normal builds evaluate only the original expression.
#[macro_export]
macro_rules! traced_type {
    ($name:expr) => {{
        #[cfg(feature = "trace-types")]
        {
            $crate::type_trace::record($name)
        }
        #[cfg(not(feature = "trace-types"))]
        {
            $name
        }
    }};
}

mod arena;
mod cache;
mod reference;
pub use reference::TypeRef;
pub mod generics;
pub mod limits;
pub use limits::Limits;
pub mod numbers;
pub mod parse;
mod paths;
pub use paths::{Interner, PathId};
pub mod unions;
use tree_sitter::Node;
use unions::UNKNOWN;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Receiver {
    pub name: TypeRef,
    pub class: bool,
}

impl Interner {
    pub fn instance(&self, name: &str) -> Receiver {
        Receiver {
            name: self.typed(name),
            class: false,
        }
    }

    pub fn class(&self, name: &str) -> Receiver {
        Receiver {
            name: self.typed(name),
            class: true,
        }
    }
}

pub fn display(ty: Option<Receiver>) -> String {
    traced_type!(match ty {
        Some(Receiver { name, class }) if !name.is_empty() && name != UNKNOWN => {
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            if class { format!("{name}.class") } else { name }
        }
        _ => UNKNOWN.into(),
    })
}

// Share the same joins between live hints and closed-file summaries.
pub fn collection_literal<'a>(
    paths: &Interner,
    expr: Node<'a>,
    mut infer: impl FnMut(Node<'a>) -> Option<Receiver>,
) -> Option<String> {
    if expr.named_child_count() == 0 {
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
    let owner = if expr.kind() == "hash" {
        "Hash"
    } else {
        "Array"
    };
    named_collection(paths, owner, expr, infer)
}

pub fn named_collection<'a>(
    paths: &Interner,
    owner: &str,
    expr: Node<'a>,
    mut infer: impl FnMut(Node<'a>) -> Option<Receiver>,
) -> Option<String> {
    // Large tables often have just one element type. Results bounds the
    // number of distinct alternatives as it joins each row.
    let mut keys = unions::Results::new(paths);
    let mut values = unions::Results::new(paths);
    for (index, child) in expr
        .named_children(&mut expr.walk())
        .filter(|n| !n.is_extra())
        .enumerate()
    {
        if Limits::reached("COLLECTION_ITEMS", index >= Limits::COLLECTION_ITEMS) {
            return None;
        }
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
        Some(format!("{owner}({keys}, {values})"))
    } else {
        Some(format!("{owner}({values})"))
    }
}
