use super::*;
use crate::index::{calls::Call, lexical_owner};
use crate::syntax::ancestors;
use tree_sitter::Node;

fn field_parameter(label: &str, field: &str) -> bool {
    label.split([' ', ':', '=']).next() == Some(field)
}

fn constructor<'a>(ctx: &Ctx<'a>, key: Node<'a>, owner: &str, field: &str) -> Option<&'static str> {
    let pair = key.parent()?;
    if pair.kind() != "named_expr" || pair.named_child(0)? != key {
        return None;
    }
    let expr = pair.parent()?.parent()?;
    let call = Call::expanded(ctx.doc, expr)?;
    if ctx.doc.source(call.method) != "new" {
        return None;
    }
    let slot = call.args.iter().position(|a| a.node == pair)?;
    let targets = ctx.navigation_targets(call.method, call.method.start_byte());
    if targets.is_empty() {
        // Specs outside the active graph can still spell out the exact owner.
        let receiver = ctx.doc.source(expr.child_by_field_name("receiver")?);
        return (receiver.trim_start_matches("::") == owner
            && (receiver.contains("::") || lexical_owner(ctx.doc, key).is_empty()))
        .then_some("qualified_spelling");
    }
    targets
        .iter()
        .all(|(_, d)| {
            d.owner() == owner
                && d.name == "initialize"
                && call
                    .mapping(d, true)
                    .is_some_and(|slots| field_parameter(&d.parameters[slots[slot]].label, field))
        })
        .then_some("resolved")
}

impl Server {
    pub fn related_field(&self, owner: &str, name: &str) -> Value {
        let field = format!("@{name}");
        let mut warnings = std::collections::BTreeSet::new();
        let mut constructor_field = false;
        let mut items = vec![];
        for (_, index) in self.workspace_indices() {
            for d in &index.declarations {
                if d.name == "initialize"
                    && d.owner() == owner
                    && d.parameters
                        .iter()
                        .any(|p| field_parameter(&p.label, &field))
                {
                    constructor_field = true;
                }
                if !d.is_type() || d.qualified() != owner {
                    continue;
                }
                for mixin in d.mixins(false) {
                    match mixin.trim_start_matches("::") {
                        "JSON::Serializable" => {
                            warnings
                                .insert("JSON::Serializable may use the field name as a JSON key.");
                        }
                        "Jinja::Object::Auto" => {
                            warnings
                                .insert("Jinja::Object::Auto may expose this name to templates.");
                        }
                        _ => (),
                    }
                }
                if d.annotations().is_some_and(|s| {
                    s.contains("@[Jinja::Attributes") || s.contains("@[::Jinja::Attributes")
                }) {
                    warnings.insert("Jinja::Attributes may expose this name to templates.");
                }
            }
        }
        let mut parser = crate::parser();
        for (uri, source) in &self.sources {
            if source.template
                || !(source.text.contains(&field)
                    || constructor_field
                        && source.text.match_indices(name).any(|(i, _)| {
                            source.text[i + name.len()..].trim_start().starts_with(':')
                        }))
            {
                continue;
            }
            let doc = Document::new(&mut parser, source.text.clone(), 0);
            let context = OnceLock::new();
            for (byte, _) in doc.text.match_indices(name) {
                let Some(node) = doc
                    .tree
                    .root_node()
                    .named_descendant_for_byte_range(byte, byte + name.len())
                else {
                    continue;
                };
                let (role, evidence) = if node.kind() == "instance_var"
                    && doc.source(node) == field
                    && lexical_owner(&doc, node) == owner
                {
                    let parameter = node.parent().is_some_and(|p| {
                        p.kind() == "param" && p.child_by_field_name("name") == Some(node)
                    });
                    if parameter
                        && !ancestors(node)
                            .find(|n| n.kind() == "method_def")
                            .and_then(|n| n.child_by_field_name("name"))
                            .is_some_and(|n| doc.source(n) == "initialize")
                    {
                        continue;
                    }
                    (
                        if parameter {
                            "constructor_parameter"
                        } else {
                            "instance_variable"
                        },
                        "lexical_owner",
                    )
                } else if constructor_field
                    && doc.source(node) == name
                    && node.parent().is_some_and(|p| p.kind() == "named_expr")
                {
                    let ctx = context.get_or_init(|| self.analysis(uri, &doc));
                    let Some(evidence) = constructor(ctx, node, owner, &field) else {
                        continue;
                    };
                    ("named_argument", evidence)
                } else {
                    continue;
                };
                items.push(json!({"role":role,"evidence":evidence,"location":location_at(uri,doc.range(node))}));
            }
        }
        json!({"field":field,"locations":items,"rename_warnings":warnings})
    }
}
