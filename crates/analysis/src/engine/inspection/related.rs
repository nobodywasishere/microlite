use super::*;
use crate::index::{calls::Call, lexical_owner};
use microlite_syntax::ancestors;
use tree_sitter::Node;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldRole {
    ConstructorParameter,
    InstanceVariable,
    NamedArgument,
}
pub struct FieldUse {
    pub role: FieldRole,
    pub location: Location,
}
impl FieldRole {
    pub fn evidence(&self) -> &'static str {
        match self {
            Self::NamedArgument => "resolved",
            Self::InstanceVariable | Self::ConstructorParameter => "lexical_owner",
        }
    }
}
pub struct FieldRelations {
    pub field: String,
    pub locations: Vec<FieldUse>,
    pub rename_warnings: std::collections::BTreeSet<String>,
}

fn constructor<'a>(ctx: &Ctx<'a>, key: Node<'a>, owner: &str, field: &str) -> Option<FieldRole> {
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
        return None;
    }
    targets
        .iter()
        .all(|(_, d)| {
            d.owner() == owner
                && d.name == "initialize"
                && call.mapping(d, true).is_some_and(|slots| {
                    d.parameters[slots[slot]].instance_field.as_deref() == Some(field)
                })
        })
        .then_some(FieldRole::NamedArgument)
}

impl AnalysisHost {
    pub fn related_field(&self, owner: &str, name: &str) -> FieldRelations {
        let field = format!("@{name}");
        let mut parser = crate::parser();
        let mut warnings = std::collections::BTreeSet::new();
        let mut labels = std::collections::BTreeSet::new();
        let mut items = vec![];
        for (_, index) in self.workspace_indices() {
            for d in &index.declarations {
                if d.name == "initialize" && d.owner() == owner {
                    labels.extend(
                        d.parameters
                            .iter()
                            .filter(|p| p.instance_field.as_deref() == Some(&field))
                            .map(|p| p.name.as_str()),
                    );
                }
                let on_type = d.is_type() && d.qualified() == owner;
                if on_type {
                    for mixin in d.mixins(false) {
                        warnings.insert(format!(
                            "Review include {mixin} for external names derived from this field."
                        ));
                    }
                }
                if (on_type || d.owner() == owner && d.backing_field().as_ref() == Some(&field))
                    && let Some(text) = d.annotations()
                {
                    let doc = Document::new(&mut parser, text.into(), 0);
                    let root = doc.tree.root_node();
                    for annotation in root
                        .named_children(&mut root.walk())
                        .filter(|n| n.kind() == "annotation")
                    {
                        if let Some(path) = annotation.named_child(0) {
                            warnings.insert(format!(
                                "Review @[{}] for external names derived from this field.",
                                doc.source(path)
                            ));
                        }
                    }
                }
            }
        }
        let mut spellings = labels.clone();
        spellings.insert(name);
        for (uri, source) in &self.workspace.sources {
            if source.format.is_template()
                || !(source.text.contains(&field)
                    || labels.iter().any(|label| {
                        source.text.match_indices(label).any(|(i, _)| {
                            source.text[i + label.len()..].trim_start().starts_with(':')
                        })
                    }))
            {
                continue;
            }
            let doc = Document::new(&mut parser, source.text.clone(), 0);
            let context = OnceLock::new();
            for (byte, spelling) in spellings.iter().flat_map(|s| doc.text.match_indices(s)) {
                let Some(node) = doc
                    .tree
                    .root_node()
                    .named_descendant_for_byte_range(byte, byte + spelling.len())
                else {
                    continue;
                };
                let role = if spelling == name
                    && node.kind() == "instance_var"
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
                    if parameter {
                        FieldRole::ConstructorParameter
                    } else {
                        FieldRole::InstanceVariable
                    }
                } else if labels.contains(spelling)
                    && doc.source(node) == spelling
                    && node.parent().is_some_and(|p| p.kind() == "named_expr")
                {
                    let ctx = context.get_or_init(|| self.analysis(uri, &doc));
                    let Some(role) = constructor(ctx, node, owner, &field) else {
                        continue;
                    };
                    role
                } else {
                    continue;
                };
                items.push(FieldUse {
                    role,
                    location: Location::new(uri, doc.span(node)),
                });
            }
        }
        FieldRelations {
            field,
            locations: items,
            rename_warnings: warnings,
        }
    }
}
