//! Translate UTF-16 positions and editor responses at the JSON boundary.
use crate::{
    document::{Document, Position, Span},
    syntax::{
        auto_end,
        ranges::{self, FoldKind},
    },
};
use serde_json::{Value, json};

impl Span {
    pub fn json(&self) -> Value {
        json!({
            "start":{"line":self.start.line, "character":self.start.character},
            "end":{"line":self.end.line, "character":self.end.character}
        })
    }
}

impl Document {
    pub fn offset(&self, position: &Value) -> Option<usize> {
        self.byte_offset(Position {
            line: usize::try_from(position.get("line")?.as_u64()?).ok()?,
            character: usize::try_from(position.get("character")?.as_u64()?).ok()?,
        })
    }

    pub fn range(&self, node: tree_sitter::Node) -> Value {
        self.span(node).json()
    }

    pub fn edit_range(&self, start: usize, end: usize) -> Value {
        self.byte_span(start, end).json()
    }
}

pub(super) fn auto_end(doc: &Document, byte: usize, options: &Value) -> Option<Value> {
    let unit = if options["insertSpaces"].as_bool()? {
        let width = options["tabSize"]
            .as_u64()
            .filter(|n| (1..=16).contains(n))?;
        " ".repeat(width as usize)
    } else {
        "\t".to_owned()
    };
    let edit = auto_end::edit(doc, byte, &unit)?;
    Some(json!({"range":edit.span.json(), "newText":edit.text}))
}

pub(super) fn folding(doc: &Document) -> Value {
    Value::Array(
        ranges::folding(doc)
            .into_iter()
            .map(|fold| {
                let mut item = json!({"startLine":fold.start, "endLine":fold.end});
                if let Some(kind) = fold.kind {
                    item["kind"] = match kind {
                        FoldKind::Comment => "comment",
                        FoldKind::Imports => "imports",
                    }
                    .into();
                }
                item
            })
            .collect(),
    )
}

pub(super) fn selection(doc: &Document, positions: &Value) -> Option<Value> {
    let mut results = Vec::new();
    for pos in positions.as_array()? {
        let byte = doc.offset(pos)?;
        let mut selection = Value::Null;
        for span in ranges::selection(doc, byte).into_iter().rev() {
            let mut child = json!({"range":doc.edit_range(span.start, span.end)});
            if !selection.is_null() {
                child["parent"] = selection;
            }
            selection = child;
        }
        results.push(selection);
    }
    Some(Value::Array(results))
}
