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

pub(super) struct Open<'a> {
    pub uri: &'a str,
    pub language: Option<&'a str>,
    pub version: i64,
    pub text: &'a str,
}

impl<'a> Open<'a> {
    pub fn parse(p: &'a Value) -> Reply<Self> {
        let file = &p["textDocument"];
        Ok(Self {
            uri: uri(p)?,
            language: file["languageId"].as_str(),
            version: file["version"].as_i64().ok_or(INVALID)?,
            text: file["text"].as_str().ok_or(INVALID)?,
        })
    }
}

pub(super) struct Change<'a> {
    pub uri: &'a str,
    pub version: i64,
    pub text: Option<&'a str>,
}

impl<'a> Change<'a> {
    pub fn parse(p: &'a Value) -> Reply<Self> {
        // A stale notification is ignored, even with a malformed change.
        // For full sync only the last replacement matters.
        let text = p["contentChanges"]
            .as_array()
            .and_then(|changes| changes.last())
            .filter(|last| last.get("range").is_none())
            .and_then(|last| last["text"].as_str());
        Ok(Self {
            uri: uri(p)?,
            version: p["textDocument"]["version"].as_i64().ok_or(INVALID)?,
            text,
        })
    }
}

pub(super) struct DiskFile<'a> {
    pub uri: &'a str,
    pub language: Option<&'a str>,
    pub root: Option<&'a str>,
    pub sdk: bool,
    // Even a malformed disk notification invalidates dependent program caches.
    pub text: Reply<Option<&'a str>>,
}

impl<'a> DiskFile<'a> {
    pub fn parse(p: &'a Value, sdk: bool) -> Reply<Self> {
        // A missing text field is invalid. Explicit null removes a source.
        let text = match p.get("text") {
            Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.as_str())),
            _ => Err(INVALID),
        };
        Ok(Self {
            uri: p["uri"].as_str().ok_or(INVALID)?,
            language: p["languageId"].as_str(),
            root: p["rootUri"].as_str(),
            sdk,
            text,
        })
    }
}

pub(super) struct Cursor<'a> {
    pub uri: &'a str,
    pub byte: usize,
}

pub(super) struct Range<'a> {
    pub uri: &'a str,
    pub span: Span,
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

    pub fn offsets(&self, doc: &Document) -> Reply<(usize, usize)> {
        let start = doc.byte_offset(self.span.start).ok_or(INVALID)?;
        let end = doc.byte_offset(self.span.end).ok_or(INVALID)?;
        if start > end {
            return Err(INVALID);
        }
        Ok((start, end))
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Query {
    Hover,
    Definition,
    TypeDefinition,
    Implementation,
    Completion,
    SignatureHelp,
    InlayHint,
}

pub(super) struct Editor<'a> {
    pub method: Query,
    pub range: Range<'a>,
    pub compact_unknowns: Option<bool>,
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
