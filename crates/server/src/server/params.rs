//! Decode borrowed request fields once, before passing them to a handler.
use super::dispatch::{INVALID, Reply};
use super::*;
use crate::document::Span;

pub(super) fn uri(p: &Value) -> Reply<&str> {
    p["textDocument"]["uri"].as_str().ok_or(INVALID)
}

pub(super) fn root(p: &Value) -> Reply<String> {
    let root = p["rootUri"].as_str().ok_or(INVALID)?;
    Ok(format!("{}/", root.trim_end_matches('/')))
}

pub(super) fn open(p: &Value) -> Reply<DocumentChange<'_>> {
    let file = &p["textDocument"];
    Ok(DocumentChange::Open {
        uri: uri(p)?,
        language: file["languageId"].as_str(),
        version: file["version"].as_i64().ok_or(INVALID)?,
        text: file["text"].as_str().ok_or(INVALID)?,
    })
}

pub(super) fn change(p: &Value) -> Reply<DocumentChange<'_>> {
    // A stale notification is ignored, even with a malformed change.
    // For full sync only the last replacement matters.
    let text = p["contentChanges"]
        .as_array()
        .and_then(|changes| changes.last())
        .filter(|last| last.get("range").is_none())
        .and_then(|last| last["text"].as_str());
    Ok(DocumentChange::Replace {
        uri: uri(p)?,
        version: p["textDocument"]["version"].as_i64().ok_or(INVALID)?,
        text,
    })
}

pub(super) struct Cursor<'a> {
    pub uri: &'a str,
    pub byte: usize,
}

impl<'a> Range<'a> {
    pub fn parse(p: &'a Value) -> Reply<Self> {
        Self::for_uri(uri(p)?, p)
    }

    fn for_uri(uri: &'a str, p: &Value) -> Reply<Self> {
        let range = &p["range"];
        Ok(Self {
            uri,
            span: Span {
                start: protocol::position(&range["start"]).ok_or(INVALID)?,
                end: protocol::position(&range["end"]).ok_or(INVALID)?,
            },
        })
    }
}

pub(super) fn quickfixes(p: &Value) -> Reply<bool> {
    let Some(only) = p["context"].get("only") else {
        return Ok(true);
    };
    Ok(only
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .any(|kind| kind == "quickfix" || kind == ""))
}

impl<'a> Editor<'a> {
    pub fn parse(method: Query, uri: &'a str, p: &Value) -> Reply<Self> {
        let range = if method == Query::InlayHint {
            Range::for_uri(uri, p)?
        } else {
            let start = protocol::position(&p["position"]).ok_or(INVALID)?;
            Range {
                uri,
                span: Span { start, end: start },
            }
        };
        Ok(Self {
            method,
            range,
            compact_unknowns: p["compactUnknowns"].as_bool(),
        })
    }
}
