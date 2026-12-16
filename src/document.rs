use serde_json::{Value, json};
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

/// Only open buffers retain their text and parse tree.
pub struct Document {
    pub text: String,
    pub tree: Tree,
    // Only populated if a partial expression swallowed a block delimiter.
    original: Option<Tree>,
    pub version: i64,
}

impl Document {
    pub fn new(parser: &mut Parser, text: String, version: i64) -> Self {
        let tree = parser.parse(&text, None).expect("parser configured");
        let mut doc = Self {
            text,
            tree,
            original: None,
            version,
        };
        doc.recover(parser);
        doc
    }

    pub fn change(&mut self, parser: &mut Parser, text: String, version: i64) {
        if version <= self.version {
            return;
        }
        self.version = version;
        if text == self.text {
            return;
        }

        // Full LSP synchronization, one minimal UTF-8 edit for tree-sitter.
        let old = &self.text;
        let mut start = old
            .bytes()
            .zip(text.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(start) || !text.is_char_boundary(start) {
            start -= 1;
        }
        let suffix: usize = old[start..]
            .chars()
            .rev()
            .zip(text[start..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        let old_end = old.len() - suffix;
        let new_end = text.len() - suffix;
        if let Some(original) = self.original.take() {
            self.tree = original;
        }
        self.tree.edit(&InputEdit {
            start_byte: start,
            old_end_byte: old_end,
            new_end_byte: new_end,
            start_position: point(old, start),
            old_end_position: point(old, old_end),
            new_end_position: point(&text, new_end),
        });
        self.tree = parser
            .parse(&text, Some(&self.tree))
            .expect("parser configured");
        self.text = text;
        self.recover(parser);
    }

    // A trailing dot can consume the next control keyword as a method,
    // leaving an "end" parsed as a bare identifier and later methods in
    // the wrong scope. Reuse unaffected subtrees and preserve byte offsets.
    fn recover(&mut self, parser: &mut Parser) {
        let root = self.tree.root_node();
        if !root.has_error()
            && !root
                .named_child(root.named_child_count().saturating_sub(1))
                .is_some_and(|last| last.kind() == "identifier" && self.source(last) == "end")
        {
            return;
        }
        let mut repaired = None;
        for (start, _) in self.text.match_indices('.') {
            let tail = &self.text[start + 1..];
            let name = tail.trim_start();
            if !tail[..tail.len() - name.len()].contains('\n') {
                continue;
            }
            let at = self.text.len() - name.len();
            let Some(id) = root.named_descendant_for_byte_range(at, at + 1) else {
                continue;
            };
            if id.kind() != "identifier"
                || !matches!(
                    self.source(id),
                    "if" | "elsif"
                        | "unless"
                        | "while"
                        | "until"
                        | "case"
                        | "when"
                        | "begin"
                        | "rescue"
                        | "else"
                        | "ensure"
                        | "end"
                        | "def"
                        | "return"
                        | "yield"
                        | "break"
                        | "next"
                )
                || !id
                    .parent()
                    .is_some_and(|call| call.child_by_field_name("method") == Some(id))
            {
                continue;
            }
            let (text, tree) =
                repaired.get_or_insert_with(|| (self.text.clone(), self.tree.clone()));
            text.replace_range(start..start + 1, " ");
            let end = point(text, start + 1);
            tree.edit(&InputEdit {
                start_byte: start,
                old_end_byte: start + 1,
                new_end_byte: start + 1,
                start_position: Point::new(end.row, end.column - 1),
                old_end_position: end,
                new_end_position: end,
            });
        }
        if let Some((text, old)) = repaired
            && let Some(tree) = parser.parse(&text, Some(&old))
        {
            self.original = Some(std::mem::replace(&mut self.tree, tree));
        }
    }

    pub fn source(&self, node: Node) -> &str {
        &self.text[node.byte_range()]
    }

    pub fn range(&self, node: Node) -> Value {
        json!({"start":position(&self.text, node.start_byte(), node.start_position()),
               "end":position(&self.text, node.end_byte(), node.end_position())})
    }

    pub fn edit_range(&self, start: usize, end: usize) -> Value {
        json!({"start":position(&self.text,start,point(&self.text,start)),
               "end":position(&self.text,end,point(&self.text,end))})
    }

    pub fn offset(&self, position: &Value) -> Option<usize> {
        let line = usize::try_from(position.get("line")?.as_u64()?).ok()?;
        let mut units = usize::try_from(position.get("character")?.as_u64()?).ok()?;
        let start = if line == 0 {
            0
        } else {
            self.text.match_indices('\n').nth(line - 1)?.0 + 1
        };
        let mut offset = start;
        for c in self.text[start..].chars() {
            if units == 0 || c == '\n' || c == '\r' {
                break;
            }
            units = units.checked_sub(c.len_utf16())?;
            offset += c.len_utf8();
        }
        (units == 0).then_some(offset)
    }
}

fn point(text: &str, byte: usize) -> Point {
    let before = &text[..byte];
    Point::new(
        before.bytes().filter(|&b| b == b'\n').count(),
        byte - before.rfind('\n').map_or(0, |i| i + 1),
    )
}

fn position(text: &str, byte: usize, point: Point) -> Value {
    json!({"line": point.row, "character": text[byte-point.column..byte].encode_utf16().count()})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_match_fresh_parses() {
        let mut parser = crate::parser();
        let mut doc = Document::new(&mut parser, "x = \"🤔\"\r\n".into(), 1);
        for (i, s) in [
            "x = \"🤗\"\r\nx.",
            "x = \"🤗\"\nx.size",
            "def x\n  1\nend\n",
            "",
        ]
        .iter()
        .enumerate()
        {
            doc.change(&mut parser, s.to_string(), 2 + i as i64);
            let fresh = parser.parse(s, None).unwrap();
            assert_eq!(doc.tree.root_node().to_sexp(), fresh.root_node().to_sexp());
        }
    }
    #[test]
    fn positions_are_utf16() {
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, "a\r\n\"🤗\"; Foo".into(), 1);
        let start = json!({"line":1,"character":6});
        assert_eq!(doc.offset(&start), Some(doc.text.find("Foo").unwrap()));
        assert_eq!(doc.offset(&json!({"line":1,"character":2})), None);
        assert_eq!(doc.range(doc.tree.root_node())["end"]["character"], 9);
    }
}
