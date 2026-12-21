//! Search declarations without parsing closed files or expanding a program.
use super::SpanExt;
use crate::{
    Server,
    index::{Declaration, Index, outline},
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
                    "name": item.name, "kind": item.symbol_kind(), "detail": item.signature,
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
                        "name":d.name,"kind":d.symbol_kind(),"containerName":d.owner(),
                        "location":{"uri":uri,"range":d.selection.json()}
                    })
                })
                .collect(),
        ))
    }
}
