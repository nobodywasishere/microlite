//! Present all distinct targets found across a template's render sites.
pub use microlite_semantics::analysis::Location;
use microlite_semantics::analysis::{
    Analysis,
    references::{ReferenceFile, offsets},
};
use microlite_syntax::document::Span;

pub fn definition(
    ctx: &mut Analysis<'_>,
    byte: usize,
    imports: impl Fn(&str, &str) -> Vec<String>,
) -> Vec<Location> {
    ctx.locations(|a| a.definition(byte, |path| imports(a.uri, path)))
}

pub fn type_definition(ctx: &mut Analysis<'_>, byte: usize) -> Vec<Location> {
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

pub fn implementation(ctx: &mut Analysis<'_>, byte: usize) -> Vec<Location> {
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

pub fn reference_highlights(
    ctx: &Analysis<'_>,
    byte: usize,
    file: &ReferenceFile,
) -> Vec<Highlight> {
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
