//! Private operations for hosts that supply sources and macro inputs.
//! Native callers invoke Server methods directly. The WASM bridge decodes
//! these operations separately from untrusted language-server requests.
use super::{Expansion, InputState, Server};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(
    tag = "op",
    content = "params",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostOperation {
    Indexing {
        active: bool,
        complete: Option<bool>,
    },
    File {
        uri: String,
        language_id: Option<String>,
        // Require an explicit null for deletion. A missing field is malformed.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        text: Option<String>,
    },
    Stdlib {
        uri: String,
        root_uri: Option<String>,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        text: Option<String>,
    },
    BeginExpansions {
        root_uri: String,
    },
    Expansions {
        root_uri: String,
        ticket: u64,
        records: Vec<Expansion>,
    },
    InvalidateRuns {
        root_uri: String,
    },
    MacroRequests {},
    MacroInput {
        ticket: u64,
        state: InputState,
        text: Option<String>,
    },
}

impl Server {
    pub fn host(&mut self, operation: HostOperation) -> Option<Value> {
        use HostOperation::*;
        match operation {
            Indexing { active: true, .. } => self.begin_indexing(),
            Indexing { complete, .. } => self.finish_indexing(complete.unwrap_or(true)),
            File {
                uri,
                text,
                language_id,
            } => self.index_source(&uri, text.as_deref(), language_id.as_deref()),
            Stdlib {
                uri,
                text,
                root_uri,
            } => self.index_stdlib(&uri, text.as_deref(), root_uri.as_deref()),
            BeginExpansions { root_uri } => return Some(self.begin_expansions(&root_uri)?.into()),
            Expansions {
                root_uri,
                ticket,
                records,
            } => return Some(self.install_expansions(&root_uri, ticket, &records)?.into()),
            InvalidateRuns { root_uri } => return Some(self.invalidate_runs(&root_uri).into()),
            MacroRequests {} => return Some(json!(self.macro_requests())),
            MacroInput {
                ticket,
                state,
                text,
            } => return Some(self.macro_input(ticket, state, text.as_deref()).into()),
        }
        Some(Value::Null)
    }
}
