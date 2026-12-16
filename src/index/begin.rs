use super::{Document, Index, Node, Parameter, ParameterKind, Summary};
use tree_sitter::{Parser, Range};

const BINARY: &str = "@[::Primitive(:binary)]";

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

        if owner.is_empty() && doc.source(body).contains("@[::Primitive(:") {
            let previous = self.last_doc;
            self.primitive_conversions(doc, body);
            if body.byte_range().len() <= 65536 && doc.source(body).contains(BINARY) {
                self.binary_primitives(doc, body, body, &mut vec![], &mut 32_768);
            }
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
        let outer = body
            .named_children(&mut body.walk())
            .find(|n| n.kind() == "macro_for")?;
        let methods = outer.child_by_field_name("body")?;
        let (var, inputs) = loop_inputs(doc, body, outer)?;
        if struct_variable(doc, methods) != Some(var) {
            return None;
        }
        let owners: Vec<_> = inputs.into_iter().map(|n| doc.source(n)).collect();
        let inner = methods
            .named_children(&mut methods.walk())
            .find(|n| n.kind() == "macro_for")?;
        let table = inner.child_by_field_name("cond")?;
        let template = doc.source(inner.child_by_field_name("body")?);
        if table.kind() != "named_tuple"
            || table.named_child_count() > 24
            || table.byte_range().len() > 2048
            || !doc.source(inner).starts_with("{% for name, type in ")
            || !statements(template).eq([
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

    // Expand only literal loop inputs used by primitive stubs. Keep the
    // original tokens for navigation, without executing project macros.
    fn binary_primitives<'a>(
        &mut self,
        doc: &'a Document,
        root: Node<'a>,
        body: Node<'a>,
        bindings: &mut Vec<(&'a str, Node<'a>)>,
        budget: &mut usize,
    ) {
        for part in body.named_children(&mut body.walk()) {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            if part.kind() == "macro_for" && bindings.len() < 3 {
                let Some((var, values)) = loop_inputs(doc, root, part) else {
                    continue;
                };
                let Some(inner) = part.child_by_field_name("body") else {
                    continue;
                };
                if bindings.is_empty() && struct_variable(doc, inner) != Some(var) {
                    continue;
                }
                for value in values {
                    bindings.push((var, value));
                    self.binary_primitives(doc, root, inner, bindings, budget);
                    bindings.pop();
                }
            } else if part.kind() == "macro_content" && !bindings.is_empty() {
                // The argument splice ends this piece of template text.
                // Read the complete header from the surrounding loop.
                let Some(offset) = doc.source(part).rfind(BINARY) else {
                    continue;
                };
                let start = part.start_byte() + offset;
                let line_start = doc.text[..start].rfind('\n').map_or(0, |n| n + 1);
                let mut lines = statements(&doc.text[line_start..body.end_byte()]);
                if lines.next() == Some(BINARY)
                    && let Some(def) = lines.find(|line| !line.starts_with("@["))
                    && lines.next() == Some("end")
                {
                    self.binary(doc, part, bindings, def);
                }
            }
        }
    }

    fn binary(
        &mut self,
        doc: &Document,
        anchor: Node,
        bindings: &[(&str, Node)],
        def: &str,
    ) -> Option<()> {
        let lookup = |expr| {
            let var = splice(expr)?;
            bindings
                .iter()
                .rev()
                .find(|(name, _)| *name == var)
                .map(|(_, node)| *node)
        };
        let owner = doc.source(bindings.first()?.1);
        let (name, tail) = def.strip_prefix("def ")?.split_once('(')?;
        let (arg, result) = tail.split_once(')')?;
        let (param, rhs) = arg.split_once(':')?;
        let param = param.trim();
        let rhs = doc.source(lookup(rhs.trim())?);
        let result = result.trim_start().strip_prefix(':')?.trim();
        let result = if result == "self" || result.starts_with(char::is_uppercase) {
            result
        } else {
            doc.source(lookup(result)?)
        };
        let (key, op, span) = if let Some(node) = lookup(name) {
            (node, doc.source(node), doc.span(node))
        } else {
            if name.is_empty() || name.contains(['{', '}', ' ']) {
                return None;
            }
            let start = anchor.start_byte() + doc.source(anchor).rfind("def ")? + 4;
            (anchor, name, doc.byte_span(start, start + name.len()))
        };
        self.declare_as(doc, key, key, owner, 6, Some(op));
        let method = self.declarations.last_mut()?;
        method.selection = span;
        method.generated = true;
        method.signature = format!("def {op}({param} : {rhs}) : {result}");
        method.ty = Some(Summary::Named(result.into()));
        method.parameters.push(Parameter {
            name: param.into(),
            label: format!("{param} : {rhs}"),
            ty: Some(rhs.into()),
            kind: ParameterKind::Positional,
            required: true,
        });
        Some(())
    }
}

fn splice(expr: &str) -> Option<&str> {
    Some(
        expr.strip_prefix("{{")?
            .strip_suffix("}}")?
            .trim()
            .strip_suffix(".id")?
            .trim(),
    )
}

fn loop_inputs<'a>(
    doc: &'a Document,
    root: Node<'a>,
    part: Node<'a>,
) -> Option<(&'a str, Vec<Node<'a>>)> {
    let var = doc.source(part.child_by_field_name("var")?);
    let mut table = part.child_by_field_name("cond")?;
    if table.kind() == "identifier" {
        table = assignment(doc, root, doc.source(table))?;
    }
    if table.byte_range().len() > 2048 || table.named_child_count() > 16 {
        return None;
    }
    let mut values = Vec::new();
    for child in table.named_children(&mut table.walk()) {
        let key = match table.kind() {
            "array" if doc.source(table).starts_with("%w(") => child,
            "hash" => child.named_child(0)?,
            _ => return None,
        };
        if key.kind() != "string" || key.named_child_count() != 1 {
            return None;
        }
        values.push(
            key.named_child(0)
                .filter(|n| n.kind() == "literal_content")?,
        );
    }
    Some((var, values))
}

fn statements(source: &str) -> impl Iterator<Item = &str> {
    source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

fn assignment<'a>(doc: &Document, body: Node<'a>, name: &str) -> Option<Node<'a>> {
    body.named_children(&mut body.walk()).find_map(|n| {
        if n.kind() != "macro_statement" {
            return None;
        }
        let assign = n.named_child(0)?.named_child(0)?;
        (doc.source(assign.child_by_field_name("lhs")?) == name)
            .then_some(assign.child_by_field_name("rhs")?)
    })
}

fn struct_variable<'a>(doc: &'a Document, body: Node) -> Option<&'a str> {
    splice(
        statements(doc.source(body))
            .next()?
            .strip_prefix("struct ")?,
    )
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
