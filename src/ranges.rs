//! Editor ranges come from the current parse tree, independent of indexing.
use crate::{analysis::ancestors, document::Document};
use serde_json::{Value, json};
use std::ops::Range;
use tree_sitter::Node;

struct Fold {
    start: usize,
    end: usize,
    kind: Option<&'static str>,
}

fn foldable(node: Node) -> bool {
    // Use actual delimiters for declarations, blocks, calls and macro tags.
    // A trailing type restriction can follow a collection's closing delimiter.
    matches!(
        node.kind(),
        "array"
            | "hash"
            | "string"
            | "regex"
            | "command"
            | "heredoc_body"
            | "when"
            | "in"
            | "rescue"
            | "ensure"
            | "else"
            | "elsif"
    ) || node
        .child_count()
        .checked_sub(1)
        .and_then(|i| node.child(i))
        .is_some_and(|last| matches!(last.kind(), "end" | ")" | "]" | "}" | "}}" | "%}"))
}

pub(crate) fn folding(doc: &Document) -> Value {
    // ECR adds synthetic newlines between tags. Count original lines only.
    let lines = doc.line_starts();
    let line = |byte| lines.partition_point(|&at| at <= byte) - 1;
    let mut folds: Vec<Fold> = Vec::new();
    let mut cursor = doc.tree.walk();
    'walk: loop {
        let n = cursor.node();
        if n.is_named() && !n.byte_range().is_empty() {
            let multiline = n.start_position().row != n.end_position().row;
            if matches!(n.kind(), "comment" | "require") && !multiline {
                let start = line(n.start_byte());
                if doc.text[lines[start]..n.start_byte()].trim().is_empty() {
                    let kind = Some(if n.kind() == "comment" {
                        "comment"
                    } else {
                        "imports"
                    });
                    if let Some(prev) = folds.last_mut()
                        && prev.kind == kind
                        && prev.end + 1 == start
                    {
                        prev.end = start;
                    } else {
                        folds.push(Fold {
                            start,
                            end: start,
                            kind,
                        });
                    }
                }
            } else if multiline && !n.is_error() && foldable(n) {
                let mut start = line(n.start_byte());
                if n.kind() == "heredoc_body" {
                    start = start.saturating_sub(1);
                }
                folds.push(Fold {
                    start,
                    end: line(n.end_byte() - 1),
                    kind: None,
                });
            }
            if multiline && cursor.goto_first_child() {
                continue;
            }
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }

    // Preorder gives the outermost fold first. Line-only clients need one
    // fold per start and no crossing pairs (e.g. two blocks on `end.each do`).
    let mut results = Vec::new();
    let mut ends = Vec::new();
    let mut last = None;
    for Fold { start, end, kind } in folds {
        if start >= end || last == Some(start) {
            continue;
        }
        while ends.last().is_some_and(|&e| e < start) {
            ends.pop();
        }
        if ends.last().is_some_and(|&e| e < end) {
            continue;
        }
        let mut fold = json!({"startLine":start, "endLine":end});
        if let Some(kind) = kind {
            fold["kind"] = kind.into();
        }
        results.push(fold);
        ends.push(end);
        last = Some(start);
    }
    Value::Array(results)
}

pub(crate) fn selection(doc: &Document, positions: &Value) -> Option<Value> {
    let mut results = Vec::new();
    for pos in positions.as_array()? {
        let byte = doc.offset(pos)?;
        let mut spans: Vec<Range<usize>> = Vec::new();
        if doc.code_end(byte).is_some() {
            let root = doc.tree.root_node();
            // Prefer the identifier on either side of punctuation, including
            // at EOF. Never expose a zero-width parser repair as a selection.
            let leaf = [Some(byte), byte.checked_sub(1)]
                .into_iter()
                .flatten()
                .filter_map(|start| root.named_descendant_for_byte_range(start, byte))
                .filter(|n| !n.byte_range().is_empty())
                .min_by_key(|n| n.byte_range().len());
            // Limit the depth of the recursively encoded JSON response.
            for n in leaf.into_iter().flat_map(ancestors).take(48) {
                let mut span = n.byte_range();
                if !n.is_named()
                    || n.is_error()
                    || doc.code_end(span.start).is_none()
                    || doc.code_end(span.end).is_none()
                {
                    continue;
                }
                // Statements, branches and raw macro chunks can own the
                // newline or indentation of the next statement.
                if n.kind() != "literal_content" {
                    span.end = span.start + doc.source(n).trim_end().len();
                }
                if span.end >= byte
                    && !span.is_empty()
                    && spans
                        .last()
                        .is_none_or(|child| child.end <= span.end && *child != span)
                {
                    spans.push(span);
                }
            }
        }
        if spans.is_empty() {
            let lines = doc.line_starts();
            let i = lines.partition_point(|&at| at <= byte) - 1;
            let end = lines.get(i + 1).copied().unwrap_or(doc.text.len());
            let line = doc.text[lines[i]..end].trim_end_matches(['\r', '\n']);
            spans.push(lines[i]..lines[i] + line.len());
        }
        let file = 0..doc.text.len();
        if spans.last() != Some(&file) {
            spans.push(file);
        }
        let mut selection = Value::Null;
        for span in spans.into_iter().rev() {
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
