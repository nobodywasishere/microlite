use super::*;
use crate::syntax::{ancestors, in_text};
use tree_sitter::Node;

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

fn symbol(uri: &str, d: &Declaration) -> Value {
    json!({"symbol":identity(d),"location":location(uri,d),"generated":d.generated})
}

impl Server {
    pub fn outgoing(&self, target: &Value, limit: usize) -> Option<Vec<Value>> {
        let uri = target["uri"].as_str()?;
        let doc = Document::new(&mut crate::parser(), self.source(uri)?.into(), 0);
        let ctx = self.analysis(uri, &doc);
        let id = ctx.token(doc.offset(&target["range"]["start"])?)?;
        let def = id
            .parent()
            .filter(|n| n.kind() == "method_def" && n.child_by_field_name("name") == Some(id))?;
        let mut stack: Vec<_> = def.child_by_field_name("body").into_iter().collect();
        let mut edges = vec![];
        while let Some(node) = stack.pop() {
            if matches!(
                node.kind(),
                "method_def" | "macro_def" | "annotation" | "comment"
            ) {
                continue;
            }
            if call_expr(&ctx, node).is_some() {
                for (path, d) in ctx.resolved_targets(node, node.start_byte(), false) {
                    if !d.callable()
                        || d.macro_scope.is_some()
                        || (d.name != doc.source(node)
                            && !(d.name == "initialize" && doc.source(node) == "new"))
                    {
                        continue;
                    }
                    let mut edge = symbol(path, d);
                    edge["site"] = location_at(uri, doc.range(node));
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

    // Process all sites in a file with a single tree and semantic context.
    pub fn consumers(&self, sites: &[Value], impact: bool, proposed: Option<&str>) -> Vec<Value> {
        let mut files: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for site in sites {
            if let Some(uri) = site["uri"].as_str() {
                files.entry(uri).or_default().push(site);
            }
        }
        let mut parser = crate::parser();
        let mut results = vec![];
        for (uri, sites) in files {
            let Some(source) = self.source(uri) else {
                continue;
            };
            let doc = Document::new(&mut parser, source.into(), 0);
            let ctx = self.analysis(uri, &doc);
            for site in sites {
                let Some(id) = doc
                    .offset(&site["range"]["start"])
                    .and_then(|b| ctx.token(b))
                else {
                    continue;
                };
                let Some(expr) = call_expr(&ctx, id) else {
                    continue;
                };
                let caller = ancestors(id)
                    .find(|n| n.kind() == "method_def")
                    .and_then(|n| n.child_by_field_name("name"))
                    .and_then(|n| ctx.declared_method(n));
                let mut item =
                    caller.map_or_else(|| json!({"symbol":"<top-level>"}), |d| symbol(uri, d));
                item["site"] = site.clone();
                if impact {
                    if let Some((bound, matches)) = ctx.result_requirement(expr, proposed) {
                        item["restriction"] = json!(bound);
                        if let Some(matched) = matches {
                            item["matches_restriction"] = json!(matched);
                        }
                    }
                    if let Some(parent) = expr.parent() {
                        item["context"] = json!(parent.kind());
                        if let Some(method) = ancestors(parent)
                            .take_while(|n| {
                                matches!(
                                    n.kind(),
                                    "argument_list" | "named_expr" | "call" | "expressions"
                                )
                            })
                            .find_map(|n| n.child_by_field_name("method"))
                        {
                            item["operation"] = json!(doc.source(method));
                        }
                    }
                    item["snippet"] =
                        json!(doc.text.lines().nth(id.start_position().row).map(str::trim));
                }
                results.push(item);
            }
        }
        results
    }
}
