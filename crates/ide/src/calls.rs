//! Call relationships in one selected program. The host provides file access.
use crate::analysis::{Ctx, Location};
use microlite_index::Declaration;
use microlite_syntax::{ancestors, document::Position, in_text};
use tree_sitter::Node;

pub use microlite_index::SymbolId;

pub struct CallTarget {
    pub id: SymbolId,
    pub symbol: String,
    pub location: Location,
    pub generated: bool,
}

impl CallTarget {
    pub fn new(uri: &str, d: &Declaration) -> Self {
        Self {
            id: SymbolId::new(uri, d),
            symbol: d.symbol_name(),
            location: Location::new(uri, d.selection),
            generated: d.generated,
        }
    }
}

pub struct CallSite {
    pub target: Option<CallTarget>,
    pub site: Location,
    pub impact: Option<Impact>,
}

pub struct Impact {
    pub requirement: Option<(String, Option<bool>)>,
    pub context: Option<&'static str>,
    pub operation: Option<String>,
    pub snippet: Option<String>,
}

fn call_expr<'a>(ctx: &Ctx<'a>, id: Node<'a>) -> Option<Node<'a>> {
    if !matches!(id.kind(), "identifier" | "operator") || in_text(id) {
        return None;
    }
    let parent = id.parent()?;
    if parent.kind() == "call" && parent.child_by_field_name("method") == Some(id) {
        return Some(parent);
    }
    if id.kind() != "identifier"
        || parent.child_by_field_name("name") == Some(id)
        || parent.kind() == "named_expr" && parent.named_child(0) == Some(id)
        || ctx.local_value(id)
    {
        return None;
    }
    Some(id)
}

pub fn outgoing(ctx: &Ctx<'_>, position: Position, limit: usize) -> Option<Vec<CallSite>> {
    let doc = ctx.doc;
    let id = ctx.token(doc.byte_offset(position)?)?;
    let def = id
        .parent()
        .filter(|n| n.kind() == "method_def" && n.child_by_field_name("name") == Some(id))?;
    // A method's rescue, else and ensure clauses are siblings of its body.
    // Only visit their bodies: rescue variables and types are not calls.
    // Likewise a parameter only calls methods in its default value.
    let mut stack: Vec<_> = def
        .child_by_field_name("params")
        .into_iter()
        .flat_map(|params| {
            params
                .named_children(&mut params.walk())
                .collect::<Vec<_>>()
        })
        .filter_map(microlite_index::default_value)
        .collect();
    stack.extend(
        def.named_children(&mut def.walk())
            .filter_map(|child| match child.kind() {
                "expressions" => Some(child),
                "rescue" | "else" | "ensure" => child.child_by_field_name("body"),
                _ => None,
            }),
    );
    let mut edges = vec![];
    while let Some(node) = stack.pop() {
        if matches!(
            node.kind(),
            "method_def" | "macro_def" | "annotation" | "comment"
        ) {
            continue;
        }
        if call_expr(ctx, node).is_some() {
            // The shorthand method token contains its leading dot.
            let name = if node
                .parent()
                .is_some_and(|parent| parent.kind() == "implicit_object_call")
            {
                doc.source(node).trim_start_matches('.').trim_start()
            } else {
                doc.source(node)
            };
            for (path, d) in ctx.call_edges(node) {
                if !d.callable()
                    || d.macro_scope.is_some()
                    || (d.name != name && !(d.name == "initialize" && name == "new"))
                {
                    continue;
                }
                let site = doc.byte_span(node.end_byte() - name.len(), node.end_byte());
                let edge = CallSite {
                    target: Some(CallTarget::new(path, d)),
                    site: Location::new(ctx.uri, site),
                    impact: None,
                };
                edges.push(edge);
                if edges.len() > limit {
                    return Some(edges);
                }
            }
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    edges.reverse();
    Some(edges)
}

pub fn consumer(
    ctx: &Ctx<'_>,
    site: &Location,
    expected: Option<&SymbolId>,
    impact: bool,
    proposed: Option<&str>,
) -> Option<CallSite> {
    let doc = ctx.doc;
    let id = ctx.token(doc.byte_offset(site.range.start)?)?;
    let expr = call_expr(ctx, id)?;
    if let Some(expected) = expected
        && !ctx
            .call_edges(id)
            .iter()
            .any(|(uri, d)| expected.matches(uri, d))
    {
        return None;
    }
    let caller = ancestors(id)
        .find(|n| n.kind() == "method_def")
        .and_then(|n| n.child_by_field_name("name"))
        .and_then(|n| ctx.declared_method(n));

    let impact = impact.then(|| {
        let mut details = Impact {
            requirement: ctx.result_requirement(expr, proposed),
            context: expr.parent().map(|p| p.kind()),
            operation: None,
            snippet: doc
                .text
                .lines()
                .nth(id.start_position().row)
                .map(|s| s.trim().into()),
        };
        if let Some(parent) = expr.parent() {
            details.operation = ancestors(parent)
                .take_while(|n| {
                    matches!(
                        n.kind(),
                        "argument_list" | "named_expr" | "call" | "expressions"
                    )
                })
                .find_map(|n| n.child_by_field_name("method"))
                .map(|method| doc.source(method).to_owned());
        }
        details
    });
    Some(CallSite {
        target: caller.map(|d| CallTarget::new(ctx.uri, d)),
        site: site.clone(),
        impact,
    })
}

pub struct Edge {
    pub caller: String,
    pub callee: String,
    pub site: Location,
    pub depth: usize,
}

#[derive(Default)]
pub struct Hierarchy {
    pub edges: Vec<Edge>,
    pub truncated: bool,
    pub unavailable: Vec<String>,
}

pub const EDGE_LIMIT: usize = 200;

/// Hosts decide which documents can be opened. None means unavailable,
/// an empty vector means the target was examined and has no neighbors.
pub fn hierarchy<E>(
    start: CallTarget,
    incoming: bool,
    depth: usize,
    mut expand: impl FnMut(&CallTarget, usize) -> Result<Option<Vec<CallSite>>, E>,
) -> Result<Hierarchy, E> {
    use std::collections::{HashSet, VecDeque};
    let mut result = Hierarchy::default();
    let mut queue = VecDeque::from([(start, 0)]);
    let mut seen = HashSet::new();
    while let Some((node, level)) = queue.pop_front() {
        if level == depth || !seen.insert(node.id.clone()) {
            continue;
        }
        if seen.len() > 32 || result.edges.len() >= EDGE_LIMIT {
            result.truncated = true;
            break;
        }
        let Some(children) = expand(&node, EDGE_LIMIT - result.edges.len())? else {
            result.unavailable.push(node.symbol);
            continue;
        };
        for child in children {
            if result.edges.len() == EDGE_LIMIT {
                result.truncated = true;
                break;
            }
            let other = child.target.as_ref().map_or("<top-level>", |t| &t.symbol);
            let (caller, callee) = if incoming {
                (other, node.symbol.as_str())
            } else {
                (node.symbol.as_str(), other)
            };
            result.edges.push(Edge {
                caller: caller.into(),
                callee: callee.into(),
                site: child.site,
                depth: level + 1,
            });
            if let Some(target) = child.target {
                queue.push_back((target, level + 1))
            }
        }
    }
    Ok(result)
}

#[test]
fn generated_overloads_and_siblings_have_distinct_identities() {
    let doc = microlite_syntax::document::Document::new(
        &mut microlite_syntax::parser(),
        "class A\n def run(n : Int32); end\n def run(s : String); end\n def other; end\nend".into(),
        0,
    );
    let mut index = microlite_index::Index::collect(&doc);
    let span = index.declarations[0].selection;
    let mut ids = std::collections::HashSet::new();
    for d in index.declarations.iter_mut().filter(|d| d.callable()) {
        d.selection = span;
        d.generated = true;
        ids.insert(SymbolId::new("file:///test.cr", d));
    }
    assert_eq!(ids.len(), 3);
}
