//! A newline may have exposed a missing block terminator. Try a single
//! synthetic end against the open tree, without changing the indexed file.
use crate::{analysis::ancestors, document::Document};
use serde_json::{Value, json};
use tree_sitter::{InputEdit, Node, Point, Tree};

pub(crate) fn edit(doc: &Document, byte: usize, options: &Value) -> Value {
    insertion(doc, byte, options).unwrap_or(Value::Null)
}

fn insertion(doc: &Document, byte: usize, options: &Value) -> Option<Value> {
    if doc.template.is_some() || !doc.tree.root_node().has_error() {
        return None;
    }
    let lines = doc.line_starts();
    let row = lines.partition_point(|&i| i <= byte) - 1;
    let start = lines[row];
    let text = &doc.text;
    if row == 0
        || !text[start..byte].trim_matches([' ', '\t']).is_empty()
        || !text[byte..].is_empty() && !text[byte..].starts_with(['\r', '\n'])
    {
        return None;
    }

    let tree = with_end(doc, byte, Point::new(row, byte - start))?;
    let end = tree.root_node().descendant_for_byte_range(byte, byte + 3)?;
    let block = end.parent()?;
    if end.kind() != "end"
        || block.has_error()
        || !matches!(
            block.kind(),
            "method_def"
                | "class_def"
                | "struct_def"
                | "module_def"
                | "enum_def"
                | "macro_def"
                | "if"
                | "unless"
                | "while"
                | "until"
                | "case"
                | "select"
                | "begin"
                | "block"
        )
    {
        return None;
    }
    // Only immediately after a header. Never close after the first
    // statement, a comment-only line or an unfinished parameter list.
    let mut header = end.prev_sibling()?;
    if block.kind() == "macro_def"
        && header.kind() == "expressions"
        && text[..byte].get(header.byte_range())?.trim().is_empty()
    {
        header = header.prev_sibling()?;
    }
    if header.end_position().row + 1 != row
        || matches!(header.kind(), "expressions" | "comment" | "then" | ";")
        || branch(header)
        || ancestors(block).any(|a| {
            matches!(
                a.kind(),
                "lib_def" | "interpolation" | "macro_expression" | "macro_statement"
            )
        })
    {
        return None;
    }
    let indent = indentation(text, block.start_byte());
    let tail = text[byte..].trim_start();
    if !tail.is_empty() && indentation(text, text.len() - tail.len()).len() > indent.len() {
        return None; // Do not detach an existing indented body.
    }
    if !unclosed(doc, block, indent) {
        return None;
    }
    let unit = if options["insertSpaces"].as_bool()? {
        let width = options["tabSize"]
            .as_u64()
            .filter(|n| (1..=16).contains(n))?;
        " ".repeat(width as usize)
    } else {
        "\t".to_owned()
    };
    let newline = if text[..start].ends_with("\r\n") {
        "\r\n"
    } else {
        &text[start - 1..start]
    };
    Some(
        json!({"range": doc.edit_range(start, byte), "newText": format!("{indent}{unit}{newline}{indent}end")}),
    )
}

fn indentation(text: &str, at: usize) -> &str {
    let prefix = text[..at].rsplit(['\r', '\n']).next().unwrap();
    &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()]
}

fn branch(node: Node) -> bool {
    matches!(
        node.kind(),
        "when" | "in" | "else" | "elsif" | "rescue" | "ensure"
    )
}

fn closer(node: Node) -> Option<Node> {
    node.child(node.child_count().checked_sub(1)?)
        .filter(|n| n.kind() == "end")
}

// An inner opener often borrows its parent's closing token, leaving a
// missing outer end. Only give it back if the patched tree places that
// exact token on an enclosing block with the matching indentation.
fn unclosed(doc: &Document, block: Node, indent: &str) -> bool {
    let start = block.start_byte();
    let Some(token) = doc
        .tree
        .root_node()
        .descendant_for_byte_range(start, start + 1)
    else {
        return false;
    };
    let Some(node) = ancestors(token).find(|n| {
        n.is_error() || n.start_byte() == start && n.kind() == block.kind() && closer(*n).is_some()
    }) else {
        return false;
    };
    // Keep existing branches attached. If recovery flattened the original
    // opener and left further errors in the same node, ownership is unclear.
    if node.children(&mut node.walk()).any(|n| {
        n.start_byte() > start
            && (n.is_error() || branch(n) && indentation(&doc.text, n.start_byte()) == indent)
    }) {
        return false;
    }
    let Some(close) = closer(node).filter(|n| !n.is_missing()) else {
        return true;
    };
    let outer = indentation(&doc.text, close.start_byte());
    outer.len() < indent.len()
        && indent.starts_with(outer)
        && ancestors(node)
            .skip(1)
            .any(|a| a.is_error() || closer(a).is_some_and(|n| n.is_missing()))
        && ancestors(block).skip(1).any(|a| {
            closer(a).is_some_and(|n| !n.is_missing() && n.end_byte() == close.end_byte() + 3)
                && indentation(&doc.text, a.start_byte()) == outer
        })
}

// Reuse unaffected subtrees and supply three input slices instead of copying
// the entire buffer. The synthetic token starts exactly at the caret.
fn with_end(doc: &Document, byte: usize, at: Point) -> Option<Tree> {
    let mut tree = doc.tree.clone();
    tree.edit(&InputEdit {
        start_byte: byte,
        old_end_byte: byte,
        new_end_byte: byte + 3,
        start_position: at,
        old_end_position: at,
        new_end_position: Point::new(at.row, at.column + 3),
    });
    let bytes = doc.text.as_bytes();
    crate::parser().parse_with(
        &mut |i, _| {
            if i < byte {
                &bytes[i..byte]
            } else if i < byte + 3 {
                &b"end"[i - byte..]
            } else {
                &bytes[i - 3..]
            }
        },
        Some(&tree),
    )
}
