//! Static evidence from macro expressions and block splices. No user code runs.
use super::{Document, Interner, Limits, Node, Span, Summary, declared_spelling};
use crate::syntax::ancestors;
use std::collections::BTreeMap;

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct MacroScope {
    pub template: Option<Box<str>>,
    pub yields: bool,
    // Only used during the initial same-file visit. The generated declarations are cached.
    #[serde(skip)]
    pub generated_type: Option<(&'static str, super::DeclarationKind, usize)>,
    pub forward: Option<(String, String)>,
    pub block_call: Option<(String, String)>,
    pub locals: Vec<Local>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Local {
    pub name: String,
    pub span: Span,
    pub source: Source,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub enum Source {
    Typed(String),
    Call(String, String),
}

impl MacroScope {
    // A macro without a body, such as `macro mark(name)\nend`, expands to
    // nothing, but it is still a macro with a template.
    pub fn empty(doc: &Document, def: Node) -> Self {
        Self {
            template: (!def.has_error()).then(|| doc.source(def).into()),
            ..Self::default()
        }
    }

    pub fn collect(doc: &Document, body: Node) -> Self {
        let mut scope = Self::block_scope(doc, body).unwrap_or_default();
        scope.generated_type = Self::type_header(doc, body);
        scope.template = body
            .parent()
            .filter(|def| !def.has_error())
            .map(|def| doc.source(def).into());
        scope
    }

    // Recognize a literal "class {{name.id}}" header where the invocation
    // supplies the name. Dynamic member names and nested templates are opaque.
    fn type_header(
        doc: &Document,
        body: Node,
    ) -> Option<(&'static str, super::DeclarationKind, usize)> {
        let splice = body
            .named_children(&mut body.walk())
            .find(|p| p.kind() != "macro_content")?;
        if splice.kind() != "macro_expression" {
            return None;
        }
        let kind = match doc.text[body.start_byte()..splice.start_byte()].trim() {
            "class" => ("class", super::DeclarationKind::Class),
            "struct" => ("struct", super::DeclarationKind::Struct),
            "module" => ("module", super::DeclarationKind::Module),
            _ => return None,
        };
        let params = body.parent()?.child_by_field_name("params")?;
        let expr = doc.source(splice.named_child(0)?);
        let name = expr.strip_suffix(".id").unwrap_or(expr);
        let slot = params
            .named_children(&mut params.walk())
            .filter(super::has_parameter_slot)
            .position(|p| {
                p.kind() == "param"
                    && p.child_by_field_name("name")
                        .is_some_and(|id| doc.source(id) == name)
            })?;
        let rest = &doc.text[splice.end_byte()..body.end_byte()];
        let tail = rest.lines().next()?.trim();
        (tail.is_empty()
            || tail
                .strip_prefix('<')
                .is_some_and(|rest| rest.starts_with(char::is_whitespace)))
        .then_some((kind.0, kind.1, slot))
    }

    fn block_scope(doc: &Document, body: Node) -> Option<Self> {
        // Only a single unconditional splice gives the caller a unique scope.
        if !doc.source(body).contains("{{") {
            return None;
        }
        let block = body
            .parent()?
            .child_by_field_name("params")
            .and_then(|params| {
                params
                    .named_children(&mut params.walk())
                    .find(|p| p.kind() == "block_param")
                    .and_then(|p| p.child_by_field_name("name"))
                    .map(|n| doc.source(n))
            });
        let mut whole = false;
        let mut previous = None;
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
                let passes_block = block == Some(doc.source(expr));
                if passes_block || expr.kind() == "yield" || doc.source(expr) == "block.body" {
                    if slot.replace(at).is_some() {
                        return None;
                    }
                    whole = passes_block;
                }
                // Adjacent argument splices can supply their own separators.
                // Their combined value stays opaque in this fragment.
                if passes_block {
                    bytes.get_mut(..3)?.copy_from_slice(b"{ }");
                } else if previous != Some(at) || slot == Some(at) {
                    bytes.get_mut(..3)?.copy_from_slice(b"nil");
                }
                previous = Some(part.end_byte() - start);
            }
        }
        let offset = slot?;
        // Parse only this small fragment, preserving byte offsets into the
        // real macro for F12 on the locals it makes visible.
        let fragment = Document::new(&mut crate::parser(), String::from_utf8(text).ok()?, 0);
        let root = fragment.tree.root_node();
        let splice = root.named_descendant_for_byte_range(offset, offset + 3)?;
        if root.has_error() {
            return None;
        }
        let mut scope = Self {
            yields: true,
            ..Self::default()
        };
        // A whole block attached to one literal call receives that method's
        // arguments. A splice of just the body has different semantics.
        if whole {
            let call = splice.parent()?;
            if call.kind() != "call"
                || call.parent()? != root
                || root.named_child_count() != 1
                || call.child_by_field_name("block") != Some(splice)
            {
                return None;
            }
            let receiver = call.child_by_field_name("receiver")?;
            let name = call.child_by_field_name("method")?;
            if !matches!(receiver.kind(), "identifier" | "constant" | "self")
                || name.kind() != "identifier"
                || [receiver, name].iter().any(|&n| {
                    doc.text.get(start + n.start_byte()..start + n.end_byte())
                        != Some(fragment.source(n))
                })
            {
                return None;
            }
            scope.block_call = Some((
                fragment.source(receiver).into(),
                fragment.source(name).into(),
            ));
            return Some(scope);
        }
        if splice.kind() != "nil" {
            return None;
        }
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
                                declared_spelling(&fragment, param),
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

// A macro body is template text. Replace only understood splices with
// expression slots, then parse a single runtime expression. Matching the
// byte positions prevents treating a generated method name as an argument.
pub(super) fn expression(paths: &Interner, doc: &Document, body: Node) -> Option<Summary> {
    let def = body.parent()?;
    if def.has_error() {
        return None;
    }
    let mut text = String::new();
    let mut slots = BTreeMap::new();
    let mut start = body.start_byte();
    for part in body.named_children(&mut body.walk()) {
        if part.kind() == "macro_content" {
            continue;
        }
        if part.kind() != "macro_expression" || part.named_child_count() != 1 {
            return None;
        }
        let expr = part.named_child(0)?;
        let value = match expr.kind() {
            "identifier" => super::summarize_expr(paths, doc, def, expr)?,
            "yield" if expr.named_child_count() == 0 => Summary::BlockResult,
            "call" if is_block_body(doc, def, expr) => Summary::BlockResult,
            "integer" | "float" | "boolean" | "true" | "false" | "nil" | "char" | "string"
            | "symbol" => Summary::Named(super::literal_type(paths, doc, expr)?),
            _ => return None,
        };
        text.push_str(&doc.text[start..part.start_byte()]);
        slots.insert(text.len(), value);
        text.push_str("arg");
        start = part.end_byte();
    }
    text.push_str(&doc.text[start..body.end_byte()]);
    let fragment = Document::new(&mut crate::parser(), text, 0);
    let root = fragment.tree.root_node();
    if root.has_error() || !fragment.recovered_dots.is_empty() {
        return None;
    }
    let result = value(paths, &fragment, root, &mut slots, 0)?;
    slots.is_empty().then_some(result)
}

fn is_block_body(doc: &Document, def: Node, expr: Node) -> bool {
    let Some(params) = def.child_by_field_name("params") else {
        return false;
    };
    params.named_children(&mut params.walk()).any(|p| {
        p.kind() == "block_param"
            && p.child_by_field_name("name").is_some_and(|name| {
                doc.source(expr).strip_suffix(".body") == Some(doc.source(name))
            })
    })
}

fn value(
    paths: &Interner,
    doc: &Document,
    expr: Node,
    slots: &mut BTreeMap<usize, Summary>,
    depth: u8,
) -> Option<Summary> {
    if depth > Limits::INDEX_MACRO_DEPTH {
        Limits::hit("INDEX_MACRO_DEPTH");
        return None;
    }
    let mut inner = |child| value(paths, doc, child, slots, depth + 1);
    match expr.kind() {
        "expressions" if expr.named_child_count() == 1 => inner(expr.named_child(0)?),
        "identifier" if doc.source(expr) == "arg" => slots.remove(&expr.start_byte()),
        "tuple" => super::summarize_tuple(expr, inner),
        "or" | "and" => {
            let mut cursor = expr.walk();
            let mut parts = expr
                .named_children(&mut cursor)
                .filter(|n| !n.is_extra() && n.kind() != "operator");
            Some(Summary::LogicalAssignment {
                and: expr.kind() == "and",
                operands: Box::new([inner(parts.next()?)?, inner(parts.next()?)?]),
            })
        }
        "call" => super::projection(paths, doc, expr, inner),
        _ => super::literal_summary(paths, doc, expr).map(Summary::Named),
    }
}
