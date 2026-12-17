use super::{Declaration, Document, Index, Node};
use crate::macros::Value;
use std::collections::HashMap;
use tree_sitter::{Parser, Range};

const PRIMITIVE: &str = "@[::Primitive(:";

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
        if owner.is_empty()
            && body.byte_range().len() <= 65536
            && doc.source(body).contains(PRIMITIVE)
        {
            Primitives {
                doc,
                root: body,
                parser: &mut parser,
                signatures: HashMap::new(),
                steps: 65_536,
                bytes: 256 * 1024,
            }
            .visit(self, body, &mut Vec::new(), 0);
        }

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
        // The live evaluator runs the whole begin with its bindings. Running
        // its nested loops again in isolation would lose those same bindings.
        let (sites, bytes) = (self.sites.len(), self.site_bytes);
        self.visit(doc, tree.root_node(), owner);
        self.requires.truncate(requires);
        self.sites.truncate(sites);
        self.site_bytes = bytes;
    }
}

// Numeric primitive tables exceed the ordinary expansion budget by repeating
// the same typed stubs across many owners. Index only annotated, empty methods
// in bounded literal loops. Parse each distinct signature once.
struct Primitives<'a, 'p> {
    doc: &'a Document,
    root: Node<'a>,
    parser: &'p mut Parser,
    signatures: HashMap<String, Declaration>,
    steps: usize,
    bytes: usize,
}

struct Binding<'a> {
    name: &'a str,
    token: Node<'a>,
    value: Value,
}

impl<'a> Primitives<'a, '_> {
    fn visit(
        &mut self,
        index: &mut Index,
        body: Node<'a>,
        bindings: &mut Vec<Binding<'a>>,
        depth: usize,
    ) {
        let mut stubs = Vec::new();
        for part in body.named_children(&mut body.walk()) {
            // Count repeated scans of the same source as well as emitted code.
            self.steps = self.steps.saturating_sub(1 + part.byte_range().len() / 64);
            if self.steps == 0 || self.bytes == 0 {
                return;
            }
            if part.kind() == "macro_for" && depth < 3 {
                let Some(inner) = part.child_by_field_name("body") else {
                    continue;
                };
                let Some(rows) = self.rows(part) else {
                    continue;
                };
                let n = bindings.len();
                if n == 0
                    && struct_variable(self.doc, inner)
                        != rows
                            .first()
                            .and_then(|row| row.first())
                            .map(|binding| binding.name)
                {
                    continue;
                }
                for row in rows {
                    bindings.extend(row);
                    self.visit(index, inner, bindings, depth + 1);
                    bindings.truncate(n);
                }
            } else if part.kind() == "macro_content" && !bindings.is_empty() {
                for (offset, _) in self.doc.source(part).match_indices(PRIMITIVE) {
                    let start = part.start_byte() + offset;
                    let source = &self.doc.text[start..body.end_byte()];
                    let before = self.doc.text[..start].rsplit('\n').next().unwrap_or("");
                    if !before.trim().is_empty() {
                        continue;
                    }
                    let mut at = start;
                    let mut lines = source.split_inclusive('\n').take(16).filter_map(|line| {
                        let offset = at + line.len() - line.trim_start().len();
                        at += line.len();
                        let text = line.trim();
                        (!text.is_empty() && !text.starts_with('#')).then_some((offset, text))
                    });
                    if !matches!(
                        lines.next().map(|(_, line)| line),
                        Some(
                            "@[::Primitive(:convert)]"
                                | "@[::Primitive(:unchecked_convert)]"
                                | "@[::Primitive(:binary)]"
                        )
                    ) {
                        return;
                    }
                    if let Some((at, header)) = lines.find(|(_, line)| !line.starts_with("@["))
                        && header.starts_with("def ")
                        && header.len() <= 512
                        && matches!(lines.next(), Some((_, "end")))
                    {
                        stubs.push((header, at));
                    }
                }
            }
        }
        for (header, start) in stubs {
            self.stub(index, bindings, header, start);
        }
    }

    fn rows(&self, part: Node<'a>) -> Option<Vec<Vec<Binding<'a>>>> {
        let vars: Vec<_> = part
            .children_by_field_name("var", &mut part.walk())
            .map(|n| self.doc.source(n))
            .collect();
        let mut table = part.child_by_field_name("cond")?;
        if table.kind() == "identifier" {
            table = assignment(
                self.doc,
                self.root,
                self.doc.source(table),
                part.start_byte(),
            )?;
        }
        if table.byte_range().len() > 2048
            || table.named_child_count() > 16
            || vars.is_empty()
            || vars.len() > 2
        {
            return None;
        }
        let mut rows = Vec::new();
        for item in table
            .named_children(&mut table.walk())
            .filter(|n| !n.is_extra())
        {
            let mut row = Vec::new();
            for (i, name) in vars.iter().enumerate() {
                let node = match table.kind() {
                    "array" | "tuple" if i == 0 => item,
                    "hash" | "named_tuple" => item.named_child(i)?,
                    _ => return None,
                };
                let (token, value) = match node.kind() {
                    "identifier" if i == 0 && table.kind() == "named_tuple" => {
                        (node, Value::Id(self.doc.source(node).into()))
                    }
                    "constant" => (node, Value::syntax(self.doc, node)?),
                    "string" | "symbol"
                        if node.named_child_count() == 1
                            && node.named_child(0)?.kind() == "literal_content" =>
                    {
                        (node.named_child(0)?, Value::syntax(self.doc, node)?)
                    }
                    _ => return None,
                };
                row.push(Binding { name, token, value });
            }
            rows.push(row);
        }
        Some(rows)
    }

    fn stub(
        &mut self,
        index: &mut Index,
        bindings: &[Binding<'a>],
        header: &str,
        start: usize,
    ) -> Option<()> {
        let owner = self.doc.source(bindings.first()?.token);
        if !owner.starts_with(char::is_uppercase)
            || !owner.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return None;
        }
        let mut rest = header;
        let mut text = String::new();
        let mut key = None;
        while let Some((literal, expression)) = rest.split_once("{{") {
            let (expr, tail) = expression.split_once("}}")?;
            let mut parts = expr.trim().split('.');
            let name = parts.next()?;
            let binding = bindings.iter().rev().find(|b| b.name == name)?;
            let mut value = binding.value.clone();
            for (depth, op) in parts.enumerate() {
                if depth >= 4 {
                    return None;
                }
                value = value.intrinsic(op, &[])?;
            }
            let word = value.render()?;
            if word.is_empty()
                || word.len() > 128
                || !word
                    .chars()
                    .all(|c| c.is_alphanumeric() || "_?!:~<>=+-*/%&|^[]".contains(c))
            {
                return None;
            }
            if text.is_empty() && !literal.contains('(') && !literal.contains(':') {
                key = Some(binding.token);
            }
            text.push_str(literal);
            text.push_str(&word);
            rest = tail;
        }
        text.push_str(rest);
        if text.contains(['{', '}', ';']) || text.len() > 512 {
            return None;
        }
        self.bytes = self.bytes.saturating_sub(text.len());
        if self.bytes == 0 {
            return None;
        }
        let mut method = if let Some(old) = self.signatures.get(&text) {
            old.clone()
        } else {
            let parsed = Index::fragment(self.parser, format!("{text}\nend"), "")?;
            let [method] = parsed.declarations.as_slice() else {
                return None;
            };
            if method.kind != 6 || method.class_method || method.ty.is_none() {
                return None;
            }
            self.signatures.insert(text, method.clone());
            method.clone()
        };
        let (start, end) = if let Some(token) = key {
            (token.start_byte(), token.end_byte())
        } else {
            let at = start + header.len() - header.strip_prefix("def ")?.trim_start().len();
            if !self.doc.text[at..].starts_with(&method.name) {
                return None;
            }
            (at, at + method.name.len())
        };
        method.owner = owner.into();
        method.start = start;
        method.selection = self.doc.byte_span(start, end);
        method.range = method.selection;
        method.generated = true;
        index.push(method);
        Some(())
    }
}

fn statements(source: &str) -> impl Iterator<Item = &str> {
    source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

fn assignment<'a>(doc: &Document, body: Node<'a>, name: &str, before: usize) -> Option<Node<'a>> {
    body.named_children(&mut body.walk())
        .take_while(|n| n.start_byte() < before)
        .filter_map(|n| {
            if n.kind() != "macro_statement" {
                return None;
            }
            let assign = n.named_child(0)?.named_child(0)?;
            (doc.source(assign.child_by_field_name("lhs")?) == name)
                .then_some(assign.child_by_field_name("rhs")?)
        })
        .last()
}

fn struct_variable<'a>(doc: &'a Document, body: Node) -> Option<&'a str> {
    let name = statements(doc.source(body))
        .next()?
        .strip_prefix("struct ")?;
    name.strip_prefix("{{")?
        .strip_suffix("}}")?
        .trim()
        .strip_suffix(".id")
        .map(str::trim)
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
