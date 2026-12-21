//! Translate UTF-16 positions and editor responses at the JSON boundary.
use crate::{
    diagnostics::QuickFix,
    document::{Document, Position, Span},
    syntax::{
        auto_end,
        ranges::{self, FoldKind},
    },
    world::Diagnostic,
};
use microlite_ide::{
    Completion, CompletionKind, Highlight, HintLabel, Hover, InlayHint, Location, SignatureHelp,
};
use serde_json::{Value, json};

/// Serialize an existing UTF-16 span as an LSP range.
pub trait SpanExt {
    fn json(&self) -> Value;
}

impl SpanExt for Span {
    fn json(&self) -> Value {
        json!({
            "start":{"line":self.start.line, "character":self.start.character},
            "end":{"line":self.end.line, "character":self.end.character}
        })
    }
}

/// Convert between document offsets and LSP positions or ranges.
pub trait DocumentExt {
    fn offset(&self, position: &Value) -> Option<usize>;
    fn range(&self, node: tree_sitter::Node) -> Value;
    fn edit_range(&self, start: usize, end: usize) -> Value;
}

pub(super) fn position(position: &Value) -> Option<Position> {
    Some(Position {
        line: usize::try_from(position.get("line")?.as_u64()?).ok()?,
        character: usize::try_from(position.get("character")?.as_u64()?).ok()?,
    })
}

impl DocumentExt for Document {
    fn offset(&self, value: &Value) -> Option<usize> {
        self.byte_offset(position(value)?)
    }

    fn range(&self, node: tree_sitter::Node) -> Value {
        self.span(node).json()
    }

    fn edit_range(&self, start: usize, end: usize) -> Value {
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

pub(super) fn signature_help(help: Option<SignatureHelp>) -> Value {
    let Some(help) = help else {
        return Value::Null;
    };
    let mut result = json!({"activeSignature":help.active_signature.unwrap_or(0)});
    if let Some(index) = help.active_signature
        && let Some(active) = help.signatures[index].active_parameter
    {
        result["activeParameter"] = json!(active);
    }
    let mut signatures = Vec::with_capacity(help.signatures.len());
    for signature in help.signatures {
        let d = &signature;
        let mut item = json!({"label":d.label});
        item["parameters"] =
            Value::Array(d.parameters.iter().map(|p| json!({"label":p})).collect());
        if let Some(docs) = &d.documentation {
            item["documentation"] = json!({"kind":"markdown","value":docs});
        }
        if let Some(active) = signature.active_parameter {
            item["activeParameter"] = json!(active);
        }
        signatures.push(item);
    }
    result["signatures"] = Value::Array(signatures);
    result
}

pub(super) fn inlay_hints(hints: Vec<InlayHint>) -> Value {
    Value::Array(
        hints
            .into_iter()
            .map(|hint| {
                let mut item = match hint.label {
                    HintLabel::Compact => {
                        json!({"kind":1,"paddingLeft":true,"label":":"})
                    }
                    HintLabel::Type(ty) => {
                        json!({"kind":1,"paddingLeft":true,"label":format!(": {ty}")})
                    }
                    HintLabel::Parameter(name) => {
                        json!({"kind":2,"paddingRight":true,"label":format!("{name}:")})
                    }
                };
                item["position"] =
                    json!({"line":hint.position.line,"character":hint.position.character});
                item
            })
            .collect(),
    )
}

pub(super) fn hover(hover: Option<Hover>) -> Value {
    let Some(hover) = hover else {
        return Value::Null;
    };
    let contents = if let Some(docs) = hover.documentation {
        json!({"kind":"markdown", "value":format!("```crystal\n{}\n```\n\n{docs}", hover.content)})
    } else {
        json!({"kind":"plaintext", "value":hover.content})
    };
    json!({"contents":contents, "range":hover.range.json()})
}

pub(super) fn completion(items: Vec<Completion>, label_details: bool) -> Value {
    Value::Array(
        items
            .into_iter()
            .map(|item| {
                let kind = match item.kind {
                    CompletionKind::Method => 2,
                    CompletionKind::Constructor => 4,
                    CompletionKind::Field => 5,
                    CompletionKind::Variable => 6,
                    CompletionKind::Class => 7,
                    CompletionKind::Module => 9,
                    CompletionKind::Literal => 12,
                    CompletionKind::Enum => 13,
                    CompletionKind::EnumMember => 20,
                    CompletionKind::Constant => 21,
                    CompletionKind::Struct => 22,
                };
                let mut result = json!({"label":item.label,"kind":kind,"detail":item.detail,
            "textEdit":{"newText":item.edit.text,"range":item.edit.span.json()}});
                // The detail already names the owner. Clients that can show
                // it beside the label get it there too.
                if label_details && let Some(owner) = item.owner {
                    result["labelDetails"] = json!({"description":owner});
                }
                if let Some(docs) = item.documentation {
                    result["documentation"] = json!({"kind":"markdown","value":docs});
                }
                result
            })
            .collect(),
    )
}

pub(super) fn locations(items: &[Location]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|item| json!({"uri":item.uri,"range":item.range.json()}))
            .collect(),
    )
}

pub(super) fn highlights(items: Vec<Highlight>) -> Value {
    Value::Array(
        items
            .into_iter()
            .map(|hit| json!({"range":hit.range.json(), "kind":if hit.write { 3 } else { 2 }}))
            .collect(),
    )
}

fn diagnostic(issue: &Diagnostic) -> Value {
    json!({
        "range": issue.range.json(), "source": "Microlite", "severity": if issue.code=="unresolved-type" {2} else {1},
        "code": issue.code, "message": issue.message
    })
}

pub(super) fn report(issues: &[Diagnostic]) -> Value {
    let mut result = json!({"kind":"full"});
    result["items"] = Value::Array(issues.iter().map(diagnostic).collect());
    result
}

pub(super) fn actions(uri: &str, version: i64, fixes: Vec<QuickFix>) -> Value {
    Value::Array(
        fixes
            .into_iter()
            .map(|fix| {
                json!({
                    "title":fix.title, "kind":"quickfix", "isPreferred":true,
                    "diagnostics":[diagnostic(&fix.diagnostic)],
                    "edit":{"documentChanges":[{
                        "textDocument":{"uri":uri, "version":version},
                        "edits":[{"range":fix.edit.span.json(), "newText":fix.edit.text}]
                    }]}
                })
            })
            .collect(),
    )
}

pub(super) fn rename(rename: super::Rename) -> Value {
    match rename {
        super::Rename::Prepare { range, placeholder } => {
            json!({"range":range,"placeholder":placeholder})
        }
        super::Rename::Edits(files) => {
            let changes: Vec<_> = files
                .into_iter()
                .map(|file| {
                    let edits: Vec<_> = file
                        .edits
                        .into_iter()
                        .map(|edit| json!({"range":edit.span,"newText":edit.text}))
                        .collect();
                    json!({"textDocument":{"uri":file.uri,"version":file.version},"edits":edits})
                })
                .collect();
            json!({"documentChanges":changes})
        }
    }
}
