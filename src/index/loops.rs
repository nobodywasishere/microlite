//! Expand finite declaration templates using literal evidence only. The
//! regular parser and index still decide what constitutes a declaration.
use super::{Document, Index, Node, Span};

impl Index {
    pub(super) fn macro_for(&mut self, doc: &Document, node: Node, owner: &str) -> Option<()> {
        let table = node.child_by_field_name("cond")?;
        let body = node.child_by_field_name("body")?;
        if node.has_error()
            || !matches!(table.kind(), "array" | "tuple")
            || table.named_child_count() > 128
            || table.byte_range().len() > 4096
            || body.byte_range().len() > 16 * 1024
            || doc.code_end(body.start_byte())? < body.end_byte()
        {
            return None;
        }
        let vars: Vec<_> = node
            .children_by_field_name("var", &mut node.walk())
            .map(|n| doc.source(n))
            .collect();
        let mut parser = crate::parser();
        let mut budget = 256 * 1024usize;
        let mut fragments = Vec::new();
        // Reject the whole loop if any input, splice or expansion is invalid.
        for (i, item) in table
            .named_children(&mut table.walk())
            .filter(|n| !n.is_extra())
            .enumerate()
        {
            let value = Literal::read(doc, item)?;
            let index = Literal {
                kind: "integer",
                word: i.to_string(),
            };
            let values = [value, index];
            if vars.len() > values.len() {
                return None;
            }
            let (text, origins) = expand(doc, body, &vars, &values, &mut budget)?;
            let fragment = Document::new(&mut parser, text, 0);
            if fragment.tree.root_node().has_error() || !fragment.recovered_dots.is_empty() {
                return None;
            }
            fragments.push((fragment, origins));
        }

        let previous = self.last_doc;
        let imports = self.requires.len();
        for (fragment, origins) in fragments {
            let first = self.declarations.len();
            self.visit(&fragment, fragment.tree.root_node(), owner);
            let original = |span: &Span| {
                let range = span.json();
                let offset = |key: &str| origins.get(fragment.offset(&range[key])?).copied();
                Some(doc.byte_span(offset("start")?, offset("end")?))
            };
            for d in &mut self.declarations[first..] {
                d.generated = true;
                d.selection = original(&d.selection).unwrap_or_else(|| doc.span(node));
                d.range = original(&d.range).unwrap_or_else(|| doc.span(node));
            }
        }
        self.last_doc = previous;
        self.requires.truncate(imports);
        Some(())
    }
}

#[derive(Clone)]
struct Literal {
    kind: &'static str,
    word: String,
}

impl Literal {
    fn read(doc: &Document, node: Node) -> Option<Self> {
        let word = match node.kind() {
            "constant" | "integer" => doc.source(node),
            "symbol" | "string" if node.named_child_count() == 1 => doc.source(
                node.named_child(0)
                    .filter(|n| n.kind() == "literal_content")?,
            ),
            _ => return None,
        };
        // Never turn arbitrary string contents into new macro directives.
        if !word
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '?' | '!'))
        {
            return None;
        }
        Some(Self {
            kind: node.kind(),
            word: word.to_owned(),
        })
    }

    fn render(&self) -> String {
        match self.kind {
            "string" => format!("\"{}\"", self.word),
            "symbol" => format!(":{}", self.word),
            _ => self.word.clone(),
        }
    }
}

// An output byte points either to a literal byte or to the start of its
// splice. The next byte after a splice maps just past the closing braces.
// This preserves overloaded headers, prefixes, suffixes and UTF-16 offsets.
fn expand(
    doc: &Document,
    body: Node,
    vars: &[&str],
    values: &[Literal],
    budget: &mut usize,
) -> Option<(String, Vec<usize>)> {
    let mut text = String::new();
    let mut origins = Vec::new();
    let mut start = body.start_byte();
    for part in body.named_children(&mut body.walk()) {
        match part.kind() {
            "macro_content" => continue,
            "macro_expression" if part.named_child_count() == 1 => {}
            _ => return None,
        }
        let mut expr = doc.source(part.named_child(0)?).split('.');
        let name = expr.next()?;
        let mut value = values[vars.iter().position(|v| *v == name)?].clone();
        for op in expr {
            match op {
                "id" => value.kind = "id",
                "upcase" => value.word = value.word.to_uppercase(),
                "downcase" => value.word = value.word.to_lowercase(),
                _ => return None,
            }
        }
        let replacement = value.render();
        *budget = budget.checked_sub(part.start_byte() - start + replacement.len())?;
        text.push_str(&doc.text[start..part.start_byte()]);
        origins.extend(start..part.start_byte());
        text.push_str(&replacement);
        origins.resize(text.len(), part.start_byte());
        start = part.end_byte();
    }
    *budget = budget.checked_sub(body.end_byte() - start)?;
    text.push_str(&doc.text[start..body.end_byte()]);
    origins.extend(start..=body.end_byte());
    (!text.contains("{%")).then_some((text, origins))
}
