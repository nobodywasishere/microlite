use serde::{Deserialize, Serialize};
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum InputState {
    File,
    Missing,
    Directory,
    #[serde(alias = "error", alias = "pending")]
    Unavailable,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MacroRequest {
    pub root_uri: String,
    pub uri: String,
    pub ticket: u64,
    #[serde(flatten)]
    pub action: MacroAction,
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum MacroAction {
    Read,
    Drop,
    Run {
        argv: Vec<String>,
        flags: Vec<String>,
        crystal_version: Option<Box<str>>,
    },
}

// Compiler records are positional arrays in both hosts.
#[derive(Deserialize, Debug, PartialEq)]
pub struct Expansion(pub String, pub usize, pub usize, pub String, pub String);
