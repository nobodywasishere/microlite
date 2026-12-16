//! Static evidence at a macro's block splice. No user macro is executed.
use super::{Document, Node, Span, declared_type};
use crate::analysis::ancestors;

#[derive(Default)]
pub(crate) struct MacroScope {
    pub yields: bool,
    pub generated_type: Option<(&'static str, u8)>,
    pub forward: Option<(String, String)>,
    pub locals: Vec<Local>,
}

pub(crate) struct Local {
    pub name: String,
    pub span: Span,
    pub source: Source,
}

pub(crate) enum Source {
    Typed(String),
    Call(String, String),
}

impl MacroScope {
    pub fn collect(doc: &Document, body: Node) -> Self {
        let mut scope = Self::block_scope(doc, body).unwrap_or_default();
        scope.generated_type = Self::type_header(doc, body);
        scope
    }

    // Recognize a literal "class {{name.id}}" header where the invocation
    // supplies the name. Dynamic member names and nested templates are opaque.
    fn type_header(doc: &Document, body: Node) -> Option<(&'static str, u8)> {
        let splice = body
            .named_children(&mut body.walk())
            .find(|p| p.kind() != "macro_content")?;
        if splice.kind() != "macro_expression" {
            return None;
        }
        let kind = match doc.text[body.start_byte()..splice.start_byte()].trim() {
            "class" => ("class", 5),
            "struct" => ("struct", 23),
            "module" => ("module", 2),
            _ => return None,
        };
        let param = body
            .parent()?
            .child_by_field_name("params")?
            .named_child(0)?;
        let name = doc.source(param.child_by_field_name("name")?);
        let expr = doc.source(splice.named_child(0)?);
        let rest = &doc.text[splice.end_byte()..body.end_byte()];
        let tail = rest.lines().next()?.trim();
        (param.kind() == "param"
            && expr.strip_suffix(".id").unwrap_or(expr) == name
            && (tail.is_empty() || tail.starts_with("< ")))
        .then_some(kind)
    }

    fn block_scope(doc: &Document, body: Node) -> Option<Self> {
        // Only a single unconditional splice gives the caller a unique scope.
        if !doc.source(body).contains("{{") {
            return None;
        }
        let mut slot = None;
        let start = body.start_byte();
        let mut text = doc.source(body).as_bytes().to_vec();
        for part in body.named_children(&mut body.walk()) {
            let at = part.start_byte() - start;
            let bytes = &mut text[at..part.end_byte() - start];
            match part.kind() {
                "macro_content" => continue,
                "macro_var" => {
                    *bytes.first_mut()? = b'_';
                    continue;
                }
                _ => {}
            }
            for c in bytes.iter_mut() {
                if *c != b'\n' {
                    *c = b' ';
                }
            }
            if part.kind() == "macro_expression" {
                let expr = part.named_child(0)?;
                if (expr.kind() == "yield" || matches!(doc.source(expr), "block.body" | "block"))
                    && slot.replace(at).is_some()
                {
                    return None;
                }
                bytes.get_mut(..3)?.copy_from_slice(b"nil");
            }
        }
        let offset = slot?;
        // Parse only this small fragment, preserving byte offsets into the
        // real macro for F12 on the locals it makes visible.
        let fragment = Document::new(&mut crate::parser(), String::from_utf8(text).ok()?, 0);
        let root = fragment.tree.root_node();
        let splice = root.named_descendant_for_byte_range(offset, offset + 3)?;
        if splice.kind() != "nil" || root.has_error() {
            return None;
        }
        let mut scope = Self {
            yields: true,
            ..Self::default()
        };
        let path = ancestors(splice).collect::<Vec<_>>();
        let mut add = |id: Node, source| {
            let a = start + id.start_byte();
            let b = start + id.end_byte();
            if doc.text.get(a..b) == Some(fragment.source(id)) {
                scope.locals.push(Local {
                    name: fragment.source(id).into(),
                    span: doc.byte_span(a, b),
                    source,
                });
            }
        };
        for node in path.into_iter().rev() {
            match node.kind() {
                "proc" => {
                    if let Some(params) = node.child_by_field_name("params") {
                        for param in params.named_children(&mut params.walk()) {
                            if let (Some(id), Some(ty)) = (
                                param.child_by_field_name("name"),
                                declared_type(&fragment, param),
                            ) {
                                add(id, Source::Typed(ty.into()));
                            }
                        }
                    }
                }
                "block" => {
                    if let Some(call) = node.parent().filter(|p| p.kind() == "call") {
                        let receiver = match call.child_by_field_name("receiver") {
                            Some(n) if n.kind() == "constant" => fragment.source(n),
                            None => "",
                            _ => continue,
                        };
                        let name = fragment.source(call.child_by_field_name("method")?);
                        scope.forward = Some((receiver.into(), name.into()));
                    }
                }
                "expressions" => {
                    for stmt in node
                        .named_children(&mut node.walk())
                        .take_while(|s| s.end_byte() <= offset)
                    {
                        if stmt.kind() == "assign"
                            && let Some(id) = stmt
                                .child_by_field_name("lhs")
                                .filter(|n| n.kind() == "identifier")
                            && let Some(rhs) = stmt
                                .child_by_field_name("rhs")
                                .filter(|n| n.kind() == "call")
                            && let Some(obj) = rhs
                                .child_by_field_name("receiver")
                                .filter(|n| n.kind() == "identifier")
                            && let Some(name) = rhs.child_by_field_name("method")
                            && rhs.child_by_field_name("arguments").is_none()
                        {
                            add(
                                id,
                                Source::Call(
                                    fragment.source(obj).into(),
                                    fragment.source(name).into(),
                                ),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        Some(scope)
    }
}
