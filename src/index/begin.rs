use super::{Document, Index, Node};
use tree_sitter::{Parser, Range};

impl Index {
    // The grammar treats macro bodies as template text. Parse only this
    // unconditional body, keeping the original byte and point coordinates.
    pub(super) fn macro_begin(&mut self, doc: &Document, node: Node, owner: &str) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        if node.has_error()
            || doc
                .code_end(body.start_byte())
                .is_none_or(|end| end < body.end_byte())
        {
            return;
        }

        let mut parser = crate::parser();
        let mut ranges = Vec::new();
        let mut rest = body.range();
        for part in body.named_children(&mut body.walk()) {
            // File.read and Socket.tcp conditionally annotate a parameter.
            // Omit just that decoration. Other conditions stay opaque.
            if part.kind() == "macro_content" {
                continue;
            }
            if !optional_annotation(&mut parser, doc, part) {
                // A splice touching literal text can manufacture a name.
                // Crystal parses `def prefix_{{name}}` as a method named prefix_.
                let left = &doc.text[body.start_byte()..part.start_byte()];
                let right = &doc.text[part.end_byte()..body.end_byte()];
                if (!left.is_empty() && !left.ends_with(char::is_whitespace))
                    || (!right.is_empty() && !right.starts_with(char::is_whitespace))
                {
                    return;
                }
                continue;
            }
            if rest.start_byte < part.start_byte() {
                ranges.push(Range {
                    end_byte: part.start_byte(),
                    end_point: part.start_position(),
                    ..rest
                });
            }
            rest.start_byte = part.end_byte();
            rest.start_point = part.end_position();
        }
        if rest.start_byte < rest.end_byte {
            ranges.push(rest);
        }
        // An empty range list would reparse the entire file.
        if ranges.is_empty() || parser.set_included_ranges(&ranges).is_err() {
            return;
        }
        let Some(tree) = parser.parse(&doc.text, None) else {
            return;
        };
        if tree.root_node().has_error() {
            return;
        }
        // Only declarations are lifted out of the template, never imports.
        let requires = self.requires.len();
        self.visit(doc, tree.root_node(), owner);
        self.requires.truncate(requires);
    }
}

fn optional_annotation(parser: &mut Parser, doc: &Document, node: Node) -> bool {
    if !matches!(node.kind(), "macro_if" | "macro_unless")
        || node.child_by_field_name("else").is_some()
    {
        return false;
    }
    let Some(arm) = node.child_by_field_name("then") else {
        return false;
    };
    let source = doc.source(arm).trim();
    source.starts_with("@[")
        && parser.parse(source, None).is_some_and(|tree| {
            let root = tree.root_node();
            !root.has_error()
                && root
                    .named_children(&mut root.walk())
                    .all(|n| n.kind() == "annotation")
        })
}
