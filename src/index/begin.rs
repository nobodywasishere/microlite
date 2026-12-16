use super::{Document, Index, Node, Summary};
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

        if owner.is_empty() && doc.source(body).contains("@[::Primitive(:convert)]") {
            let previous = self.last_doc;
            self.primitive_conversions(doc, body);
            self.last_doc = previous;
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

    // The SDK generates both conversion methods from the same literal key.
    // Recognize just the two nested loops, without evaluating macro code.
    fn primitive_conversions(&mut self, doc: &Document, body: Node) -> Option<()> {
        let mut cursor = body.walk();
        let mut parts = body.named_children(&mut cursor);
        let numbers = parts.find_map(|n| {
            if n.kind() != "macro_statement" {
                return None;
            }
            let assign = n.named_child(0)?.named_child(0)?;
            let rhs = assign.child_by_field_name("rhs")?;
            (doc.source(assign.child_by_field_name("lhs")?) == "nums"
                && rhs.kind() == "array"
                && doc.source(rhs).starts_with("%w("))
            .then_some(rhs)
        })?;
        let outer = parts.find(|n| n.kind() == "macro_for")?;
        let methods = outer.child_by_field_name("body")?;
        if !doc.source(outer).starts_with("{% for num in nums %}")
            || !doc
                .source(methods)
                .trim_start()
                .starts_with("struct {{num.id}}")
        {
            return None;
        }
        let inner = methods
            .named_children(&mut methods.walk())
            .find(|n| n.kind() == "macro_for")?;
        let table = inner.child_by_field_name("cond")?;
        let template = doc.source(inner.child_by_field_name("body")?);
        if table.kind() != "named_tuple"
            || table.named_child_count() > 24
            || numbers.named_child_count() > 16
            || numbers.byte_range().len() + table.byte_range().len() > 2048
            || !doc.source(inner).starts_with("{% for name, type in ")
            || !template
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .eq([
                    "@[::Primitive(:convert)]",
                    "@[Raises]",
                    "def {{name.id}} : {{type}}",
                    "end",
                    "@[::Primitive(:unchecked_convert)]",
                    "def {{name.id}}! : {{type}}",
                    "end",
                ])
        {
            return None;
        }

        let owners = numbers
            .named_children(&mut numbers.walk())
            .map(|n| doc.source(n))
            .collect::<Vec<_>>();
        for field in table.named_children(&mut table.walk()) {
            let Some(key) = field.child_by_field_name("name") else {
                continue;
            };
            let Some(ty) = field.named_child(1).filter(|n| n.kind() == "constant") else {
                continue;
            };
            let ty = doc.source(ty);
            if !doc.source(key).starts_with("to_") || !owners.contains(&ty) {
                continue;
            }
            for suffix in ["", "!"] {
                let name = format!("{}{suffix}", doc.source(key));
                for owner in &owners {
                    self.declare_as(doc, field, key, owner, 6, Some(&name));
                    let method = self.declarations.last_mut()?;
                    method.generated = true;
                    method.signature = format!("def {name} : {ty}");
                    method.ty = Some(Summary::Named(ty.into()));
                }
            }
        }
        Some(())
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
