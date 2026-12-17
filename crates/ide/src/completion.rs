use microlite_semantics::analysis::{Analysis, MACRO_VARIABLES, constant};
use microlite_syntax::{ancestors, document::TextEdit, in_text};
use std::collections::BTreeMap;

pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub documentation: Option<String>,
    pub edit: TextEdit,
}

#[derive(PartialEq, Eq)]
pub enum CompletionKind {
    Method,
    Constructor,
    Field,
    Variable,
    Class,
    Module,
    Literal,
    Enum,
    EnumMember,
    Constant,
    Struct,
}

// Suggest only members available at every known render site.
pub fn completion(ctx: &mut Analysis<'_>, byte: usize) -> Vec<Completion> {
    if !ctx.multiple_renderers() {
        return completion_at(ctx, byte);
    }
    let mut result = Vec::new();
    ctx.each_renderer(|analysis| {
        let items = completion_at(analysis, byte);
        if result.is_empty() {
            result = items;
        } else {
            let labels: std::collections::BTreeSet<_> =
                items.iter().map(|item| &item.label).collect();
            result.retain(|item| labels.contains(&item.label));
        }
        !result.is_empty()
    });
    result
}

fn completion_at(ctx: &Analysis<'_>, byte: usize) -> Vec<Completion> {
    use CompletionKind::*;
    let before = &ctx.doc.text[..byte];
    let root = ctx.doc.tree.root_node();
    // Editors disagree on whether @, ? and ! belong to a word. Supply
    // the full replacement, including any suffix to the right of the caret.
    // Crystal permits every code point from U+00A0 in an identifier.
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c >= '\u{a0}';
    let stem = before.strip_suffix(['?', '!']).unwrap_or(before);
    let mut start = stem.trim_end_matches(word).len();
    if start == stem.len() {
        start = byte;
    }
    start = before[..start].trim_end_matches('@').len();
    let rest = ctx.doc.text[start..]
        .trim_start_matches('@')
        .trim_start_matches(word);
    let mut end = ctx.doc.text.len() - rest.len();
    if end > start && rest.starts_with(['?', '!']) && !rest.starts_with("!=") {
        end += 1;
    }
    let range = ctx.doc.byte_span(start, end.max(byte));
    let tail = ctx.doc.text[end..].trim_start_matches([' ', '\t']);
    let has_operator = tail.starts_with(['=', '<', '>']) || tail.starts_with("!=");
    let prefix = &before[start..];
    let mut items: Vec<Completion> = Vec::new();
    let mut seen = BTreeMap::<String, usize>::new();
    let mut add = |name: &str, kind: CompletionKind, detail: &str, docs: Option<&str>| {
        if !name.starts_with(prefix) {
            return;
        }
        if let Some(&i) = seen.get(name) {
            // Prefer a documented overload when a project reopens a core type.
            if let Some(text) = docs
                && items[i].documentation.is_none()
                && kind == Method
                && items[i].kind == Method
            {
                items[i].documentation = Some(text.to_owned());
                items[i].detail = detail.to_owned();
            }
        } else {
            seen.insert(name.to_owned(), items.len());
            // A setter must not turn an existing assignment into equality
            // or change a comparison. Leave the operator and spacing intact.
            let insert = name
                .strip_suffix('=')
                .filter(|stem| has_operator && stem.ends_with(word))
                .unwrap_or(name);
            items.push(Completion {
                label: name.to_owned(),
                kind,
                detail: detail.to_owned(),
                documentation: docs.map(str::to_owned),
                edit: TextEdit {
                    span: range,
                    text: insert.to_owned(),
                },
            });
        }
    };
    if let Some(left) = before[..start].strip_suffix('.') {
        let end = left.trim_end().len();
        if end == 0 || left.ends_with('.') {
            return vec![];
        }
        if left.ends_with('&')
            && let Some(node) = root.named_descendant_for_byte_range(end - 1, end)
            && ctx.doc.macro_context(node)
            && !in_text(node)
        {
            if let Some(ty) = ctx.shorthand_type(node, end, 0) {
                for (_, d) in ctx.api_members(&ty) {
                    add(&d.name, Method, &d.signature, d.documentation.as_deref());
                }
            }
            return items;
        }
        // A dangling dot can consume the next line as the method name.
        // Locate the expression immediately to its left even in an ERROR node.
        let Some(leaf) = ctx
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(end - 1, end)
        else {
            return vec![];
        };
        // Do not absorb the surrounding call in a bare argument (puts user.).
        let Some(obj) = ancestors(leaf)
            .take_while(|n| n.kind() != "argument_list" || n.end_byte() != end || ctx.doc.source(*n).ends_with(')'))
            .filter(|n| {
                n.end_byte() == end
                    && matches!(
                        n.kind(),
                        "call"
                            | "implicit_object_call"
                            | "constant"
                            | "identifier"
                            | "instance_var"
                            | "self"
                            | "string"
                            | "integer"
                            | "float"
                            | "array" | "tuple" | "hash" | "named_tuple" | "regex"
                            | "index_call"
                            | "generic_instance_type" | "pointerof"
                            | "true" | "false" | "char" | "symbol" | "nil"
                            | "expressions" if n.kind() != "expressions" || ctx.doc.source(*n).starts_with('(')
                    )
            })
            .last()
        else {
            return vec![];
        };
        if ctx.doc.macro_context(obj) {
            for (_, d) in ctx.macro_members(obj) {
                add(&d.name, Method, &d.signature, d.documentation.as_deref());
            }
            return items;
        }
        if let Some(recv) = ctx.receiver(obj, 0) {
            // A suggestion must be accessible on every known alternative.
            // Unknown arms retain useful candidates while editing.
            for (_, d) in ctx.visible_members(obj, &recv) {
                if d.name != "initialize" {
                    add(&d.name, Method, &d.signature, d.documentation.as_deref());
                }
            }
            if !recv.class
                && ctx
                    .program
                    .files
                    .iter()
                    .any(|(_, index)| index.constants.contains_key("Object"))
            {
                // These two casts are language operations with method syntax.
                add(
                    "as",
                    Method,
                    "as(Type)",
                    Some("Casts the receiver to the given type. Raises if the cast fails."),
                );
                add(
                    "as?",
                    Method,
                    "as?(Type)",
                    Some("Casts the receiver to the given type, returning nil if the cast fails."),
                );
            }
            if recv.class
                && let Some(ctor) = ctx.constructor(obj, &recv)
            {
                add(
                    "new",
                    Constructor,
                    &ctor.signature,
                    ctor.documentation.as_deref(),
                );
            }
        }
    } else {
        if byte > 0
            && root
                .named_descendant_for_byte_range(byte - 1, byte)
                .is_some_and(in_text)
        {
            return vec![];
        }
        // Trailing whitespace belongs to the outer syntax node. Anchor
        // completion to the preceding statement list when still inside it.
        let last = before.trim_end().len();
        let context = last
            .checked_sub(1)
            .filter(|_| last < byte)
            .and_then(|i| root.named_descendant_for_byte_range(i, last))
            .and_then(|prev| {
                ancestors(prev).find(|n| {
                    matches!(n.kind(), "expressions" | "then")
                        && (last..=byte).contains(&n.end_byte())
                })
            })
            .or_else(|| ctx.token(byte));
        let namespace = before[..start].strip_suffix("::").map(|left| {
            let offset = left.trim_end_matches(|c| word(c) || c == ':').len();
            let scope = &left[offset..];
            if scope.is_empty() {
                String::new()
            } else {
                context.map_or_else(|| scope.to_string(), |n| ctx.namespace(n, scope))
            }
        });
        let macro_node = context.filter(|n| ctx.doc.macro_context(*n));
        if let Some(node) = macro_node {
            if ctx.macro_kind_position(node) {
                if let Some(api) = ctx.macro_api()
                    && namespace.as_deref().unwrap_or("").is_empty()
                {
                    for (_, d) in api.types() {
                        add(&d.name, Class, &d.signature, d.documentation.as_deref());
                    }
                }
                return items;
            }
            if namespace.is_none() {
                for (name, ty) in MACRO_VARIABLES {
                    add(name, Variable, ty, None);
                }
                for id in ctx.bindings(node, byte) {
                    let ty = ctx.macro_local_type(id);
                    add(
                        ctx.doc.source(id),
                        Variable,
                        ty.as_deref().unwrap_or("macro variable"),
                        None,
                    );
                }
                if let Some(api) = ctx.macro_api() {
                    for (_, d) in api.methods("Crystal::Macros") {
                        add(&d.name, Method, &d.signature, d.documentation.as_deref());
                    }
                }
            }
        }
        if namespace.is_none() && !prefix.is_empty() {
            for (literal, ty) in [("true", "Bool"), ("false", "Bool"), ("nil", "Nil")] {
                add(literal, Literal, ty, Some("Crystal literal"));
            }
        }
        let owner = context.map(|node| {
            if namespace.is_none() && macro_node.is_none() {
                for id in ctx.bindings(node, byte) {
                    add(ctx.doc.source(id), Variable, "local", None);
                }
                for (name, local) in ctx.macro_locals(node) {
                    add(
                        name,
                        Variable,
                        local.ty.as_ref().map_or("macro local", |r| r.name.as_str()),
                        None,
                    );
                }
                for name in ctx.template_locals() {
                    add(name, Variable, "template local", None);
                }
            }
            ctx.implicit(node)
        });
        if namespace.is_none()
            && let Some(recv) = &owner
            && !recv.name.is_empty()
        {
            for d in ctx.implicit_members(recv, prefix, macro_node.is_some()) {
                add(&d.name, Method, &d.signature, d.documentation.as_deref());
            }
        }
        for (_, d) in ctx.declarations() {
            if constant(d) {
                let path = d.qualified();
                let (parent, leaf) = path.rsplit_once("::").unwrap_or(("", &path));
                let visible = if let Some(ref scope) = namespace {
                    parent == scope
                } else {
                    parent.is_empty()
                        || owner.as_ref().is_some_and(|o| {
                            o.name == parent
                                || o.name
                                    .strip_prefix(parent)
                                    .is_some_and(|tail| tail.starts_with("::"))
                        })
                };
                if visible {
                    let kind = match d.kind {
                        2 => Module,
                        10 => Enum,
                        14 => Constant,
                        22 => EnumMember,
                        23 => Struct,
                        _ => Class,
                    };
                    add(leaf, kind, &d.signature, d.documentation.as_deref());
                }
            } else if macro_node.is_some() && d.macro_scope.is_none() {
                continue;
            } else if let Some(scope) = &namespace {
                if scope.is_empty() && d.owner().is_empty() && d.callable() {
                    add(&d.name, Method, &d.signature, d.documentation.as_deref());
                }
            } else if d.kind == 8
                && owner
                    .as_ref()
                    .is_some_and(|r| !r.class && r.name == d.owner())
            {
                add(&d.name, Field, &d.signature, d.documentation.as_deref());
            } else if d.callable() && d.owner().is_empty() && owner.is_some() {
                add(&d.name, Method, &d.signature, d.documentation.as_deref());
            }
        }
    }
    items
}
