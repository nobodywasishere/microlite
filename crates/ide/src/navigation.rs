//! Present all distinct targets found across a template's render sites.
pub use microlite_semantics::analysis::Location;
use microlite_semantics::analysis::{
    Ctx,
    references::{ReferenceFile, offsets},
};
use microlite_syntax::document::{Document, Span};
use tree_sitter::Node;

pub fn definition(
    ctx: &mut Ctx<'_>,
    byte: usize,
    imports: impl Fn(&str, &str) -> Vec<String>,
) -> Vec<Location> {
    ctx.locations(|a| a.definition(byte, |path| imports(a.uri, path)))
}

/// Generated members share the position of the macro call that made them.
/// Point to the statement in its block whose first argument spells this name,
/// such as `required :title, String`.
pub fn generated_name(doc: &Document, invocation: Span, name: &str) -> Option<Span> {
    let at = doc.byte_offset(invocation.start)?;
    let token = doc
        .tree
        .root_node()
        .named_descendant_for_byte_range(at, at + 1)?;
    let call = token
        .parent()
        .filter(|n| n.child_by_field_name("method") == Some(token))?;
    if doc.span(token) != invocation {
        return None;
    }
    let mut spelled = Vec::new();
    let mut add = |node: Node| {
        let text = doc.source(node);
        let quoted = |s: &str| s.len() > 1 && s.starts_with('"') && s.ends_with('"');
        let trim = match node.kind() {
            "identifier" => 0..text.len(),
            "symbol" if quoted(&text[1..]) => 2..text.len() - 1,
            "symbol" => 1..text.len(),
            "string" if quoted(text) => 1..text.len() - 1,
            _ => return,
        };
        spelled.push((
            text[trim.clone()].trim_end_matches(['?', '!', '=']),
            doc.byte_span(node.start_byte() + trim.start, node.start_byte() + trim.end),
        ));
    };
    if let Some(body) = call
        .child_by_field_name("block")
        .and_then(|block| block.child_by_field_name("body"))
    {
        for statement in body.named_children(&mut body.walk()) {
            if let Some(first) = statement
                .child_by_field_name("arguments")
                .and_then(|list| list.named_child(0))
            {
                add(first);
            }
        }
    }
    // A macro can also derive names, such as `title_present?` from `:title`.
    let name = name.trim_end_matches(['?', '!', '=']);
    let derived = |part: &str| {
        !part.is_empty()
            && (name
                .strip_prefix(part)
                .is_some_and(|rest| rest.starts_with('_'))
                || name
                    .strip_suffix(part)
                    .is_some_and(|rest| rest.ends_with('_')))
    };
    let length = spelled
        .iter()
        .filter(|(part, _)| *part == name || derived(part))
        .map(|(part, _)| part.len())
        .max()?;
    let mut matches = spelled
        .iter()
        .filter(|(part, _)| part.len() == length && (*part == name || derived(part)));
    let (_, span) = matches.next()?;
    matches.next().is_none().then_some(*span)
}

pub fn type_definition(ctx: &mut Ctx<'_>, byte: usize) -> Vec<Location> {
    ctx.locations(|a| {
        let mut result = Vec::new();
        for (uri, d) in a.type_targets(byte) {
            let location = Location::new(uri, d.selection);
            if !result.contains(&location) {
                result.push(location);
            }
        }
        result
    })
}

pub fn implementation(ctx: &mut Ctx<'_>, byte: usize) -> Vec<Location> {
    ctx.locations(|a| {
        let mut hits = a.implementations_at(byte);
        hits.sort_by_key(|(uri, d)| (*uri, d.start));
        hits.dedup_by(|a, b| a.0 == b.0 && a.1.selection == b.1.selection);
        hits.into_iter()
            .map(|(uri, d)| Location::new(uri, d.selection))
            .collect()
    })
}

pub struct Highlight {
    pub range: Span,
    pub write: bool,
}

pub fn reference_highlights(ctx: &Ctx<'_>, byte: usize, file: &ReferenceFile) -> Vec<Highlight> {
    let Some(symbol) = ctx.symbol(byte, file, None) else {
        return vec![];
    };
    if symbol.targets.is_empty() {
        return vec![];
    }
    let mut result = Vec::new();
    for at in offsets(&ctx.doc.text, &symbol.name) {
        let Some(hit) = ctx.symbol(at, file, Some(&symbol.name)) else {
            continue;
        };
        if !hit.targets.iter().any(|t| symbol.targets.contains(t)) {
            continue;
        }
        let write = hit
            .targets
            .iter()
            .any(|t| t.uri == ctx.uri && t.range == hit.range)
            || ctx.token(at).is_some_and(|id| {
                id.parent().is_some_and(|p| {
                    p.kind() == "assign"
                        && p.children_by_field_name("lhs", &mut p.walk())
                            .any(|lhs| lhs == id)
                })
            });
        result.push(Highlight {
            range: hit.range,
            write,
        });
    }
    result
}
