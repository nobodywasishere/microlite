use serde_json::{Value, json};
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

/// Only open buffers retain their text and parse tree.
pub struct Document {
    pub text: String,
    pub tree: Tree,
    pub version: i64,
}

impl Document {
    pub fn new(parser: &mut Parser, text: String, version: i64) -> Self {
        let tree = parser.parse(&text, None).expect("parser configured");
        Self {
            text,
            tree,
            version,
        }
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
