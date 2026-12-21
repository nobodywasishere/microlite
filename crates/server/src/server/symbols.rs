//! Search declarations without parsing closed files or expanding a program.
use super::SpanExt;
use crate::{
    Server,
    index::{Declaration, DeclarationKind, Index, outline},
};
use serde_json::{Value, json};

/// Serialize the lexical outline as LSP document symbols.
pub trait IndexExt {
    fn symbols(&self) -> Value;
}

impl IndexExt for Index {
    fn symbols(&self) -> Value {
        fn symbols(declarations: &[Declaration]) -> Value {
            let mut result = Vec::new();
            for (item, children) in outline(declarations) {
                let mut symbol = json!({
                    "name": item.name, "kind": symbol_kind(item), "detail": item.signature,
                    "range": item.range.json(), "selectionRange": item.selection.json()
                });
                if !children.is_empty() {
                    symbol["children"] = symbols(children);
                }
                result.push(symbol);
            }
            Value::Array(result)
        }
        symbols(&self.declarations)
    }
}

impl Server {
    pub(crate) fn workspace_symbols(&self, query: &str) -> super::dispatch::Reply {
        Ok(Value::Array(
            self.search_symbols(query)
                .map_err(super::dispatch::error_code)?
                .into_iter()
                .map(|(uri, d)| {
                    json!({
                        "name":d.name,"kind":symbol_kind(d),"containerName":d.owner(),
                        "location":{"uri":uri,"range":d.selection.json()}
                    })
                })
                .collect(),
        ))
    }
}

fn symbol_kind(d: &Declaration) -> u8 {
    match d.kind {
        DeclarationKind::Method if d.owner().is_empty() => 12, // top-level function
        DeclarationKind::Method if d.name == "initialize" && !d.class_method => 9,
        DeclarationKind::Module => 2,
        DeclarationKind::Class | DeclarationKind::Intrinsic => 5,
        DeclarationKind::Method => 6,
        DeclarationKind::Field => 8,
        DeclarationKind::Enum => 10,
        DeclarationKind::Annotation => 11,
        DeclarationKind::Function => 12,
        DeclarationKind::Variable => 13,
        DeclarationKind::Constant => 14,
        DeclarationKind::EnumMember => 22,
        DeclarationKind::Struct => 23,
    }
}
