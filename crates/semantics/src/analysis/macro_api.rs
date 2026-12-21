//! Compile-time types and methods are described in the SDK's virtual Crystal::Macros
//! module. Keep these declarations separate from the runtime type graph.
use crate::{
    document::Document,
    index::{Declaration, Index},
};
use microlite_index::DeclarationKind;
use microlite_types::Limits;
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

const MODULE: &str = "Crystal::Macros";

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct MacroApi {
    #[serde(skip)]
    pub uri: String,
    methods: BTreeMap<String, Vec<Declaration>>,
    types: BTreeMap<String, Declaration>,
}

fn short(ty: &str) -> &str {
    let ty = crate::types::generics::base(ty)
        .trim()
        .trim_start_matches("::");
    match ty {
        MODULE => "",
        _ => ty.strip_prefix("Crystal::Macros::").unwrap_or(ty),
    }
}

impl MacroApi {
    pub fn collect(doc: &Document, uri: &str, paths: &crate::types::Interner) -> Self {
        let mut api = Self {
            uri: uri.into(),
            ..Self::default()
        };
        let mut index = Index::collect_in(doc, paths);
        shared_methods(doc, &mut index.declarations, paths);
        for mut d in index.declarations {
            if d.owner() != MODULE && !d.owner().starts_with("Crystal::Macros::") {
                continue;
            }
            if d.is_type() {
                // A reopening contributes methods without moving the original
                // declaration or replacing its documentation.
                if !d.private && !d.generated {
                    api.types.entry(short(&d.qualified()).into()).or_insert(d);
                }
            } else if d.kind == DeclarationKind::Method && !d.private && !d.class_method {
                // The SDK prefixes names that are reserved Crystal syntax.
                // Retain the spelling's physical selection for navigation.
                if let Some(name) = d.name.strip_prefix("__crystal_pseudo_") {
                    d.signature = d.signature.replacen(&d.name, name, 1);
                    d.name = name.into();
                }
                api.methods
                    .entry(short(d.owner()).into())
                    .or_default()
                    .push(d);
            }
        }
        api
    }

    // A generated method's literal name can live inside macro_content,
    // and a pseudo-method's spelling differs from its SDK declaration.
    pub fn method_at(&self, doc: &Document, byte: usize) -> Option<&Declaration> {
        self.methods.values().flatten().find(|d| {
            if d.start > byte {
                return false;
            }
            let Some(start) = doc.byte_offset(d.selection.start) else {
                return false;
            };
            let Some(end) = doc.byte_offset(d.selection.end) else {
                return false;
            };
            (start..=end).contains(&byte)
                && doc.text.get(start..end).is_some_and(|name| {
                    name.strip_prefix("__crystal_pseudo_").unwrap_or(name) == d.name
                })
        })
    }

    pub(crate) fn type_decl(&self, ty: &str) -> Option<(&str, &Declaration)> {
        Some((&self.uri, self.types.get(short(ty))?))
    }

    pub fn types(&self) -> Vec<(&str, &Declaration)> {
        self.types
            .values()
            .map(|d| (self.uri.as_str(), d))
            .collect()
    }

    fn ancestors<'a>(&'a self, ty: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        let mut seen = BTreeSet::new();
        std::iter::successors(Some(short(ty)), move |owner| {
            self.types.get(*owner)?.superclass().map(short)
        })
        .take_while(move |owner| seen.insert(*owner))
    }

    pub(crate) fn is_a(&self, actual: &str, wanted: &str) -> bool {
        let wanted = short(wanted);
        !wanted.is_empty() && self.ancestors(actual).any(|owner| owner == wanted)
    }

    pub fn methods(&self, ty: &str) -> Vec<(&str, &Declaration)> {
        let mut methods = Vec::new();
        let mut hidden = BTreeSet::new();
        for owner in self.ancestors(ty) {
            if let Some(local) = self.methods.get(owner) {
                // An override hides its inherited name, never sibling overloads.
                methods.extend(
                    local
                        .iter()
                        .filter(|d| !hidden.contains(d.name.as_str()))
                        .map(|d| (self.uri.as_str(), d)),
                );
                hidden.extend(local.iter().map(|d| d.name.as_str()));
            }
        }
        methods
    }
}

// The SDK shares method declarations between string-like nodes with a
// top-level template whose sole argument is the return type. Only accept
// direct substitutions of that argument. The names themselves are literal,
// so their locations belong in the template, not on the invocation.
fn shared_methods(doc: &Document, out: &mut Vec<Declaration>, paths: &crate::types::Interner) {
    let mut helpers = BTreeMap::new();
    let mut pending = vec![doc.tree.root_node()];
    let mut parser = crate::parser();
    let mut budget = Limits::MACRO_API_BYTES;
    while let Some(node) = pending.pop() {
        match node.kind() {
            "expressions" | "visibility_modifier" | "class_def" | "module_def" | "struct_def" => {
                let start = pending.len();
                pending.extend(node.named_children(&mut node.walk()));
                pending[start..].reverse();
            }
            "macro_def" if crate::index::lexical_owner(doc, node).is_empty() => {
                if let Some(name) = node.child_by_field_name("name") {
                    helpers.insert(doc.source(name), node);
                }
            }
            "call" if node.child_by_field_name("receiver").is_none() => {
                let owner = crate::index::lexical_owner(doc, node);
                if !owner.starts_with("Crystal::Macros::") {
                    continue;
                }
                let Some(method) = node.child_by_field_name("method") else {
                    continue;
                };
                let Some(&def) = helpers.get(doc.source(method)) else {
                    continue;
                };
                let Some((text, offsets)) = instantiate(doc, def, node, &mut budget) else {
                    continue;
                };
                let body = Document::new(&mut parser, text, 0);
                let root = body.tree.root_node();
                if root.has_error() || !body.recovered_dots.is_empty() {
                    continue;
                }
                // Substitution can change byte offsets even if line numbers
                // agree. Translate each endpoint via its last literal segment.
                let original = |byte| {
                    let (start, source) =
                        offsets[offsets.partition_point(|&(offset, _)| offset <= byte) - 1];
                    source + (byte - start)
                };
                for mut d in Index::collect_in(&body, paths).declarations {
                    if d.kind != DeclarationKind::Method
                        || !d.owner().is_empty()
                        || d.generated
                        || d.private
                    {
                        continue;
                    }
                    let Some(method) = root.named_descendant_for_byte_range(d.start, d.start + 1)
                    else {
                        continue;
                    };
                    let Some(name) = method.child_by_field_name("name") else {
                        continue;
                    };
                    let range = original(name.start_byte())..original(name.end_byte());
                    if doc.text.get(range.clone()) != Some(d.name.as_str()) {
                        continue;
                    }
                    d.set_owner(&owner);
                    d.start = original(method.start_byte());
                    d.range = doc.byte_span(d.start, original(method.end_byte()));
                    d.selection = doc.byte_span(range.start, range.end);
                    d.generated = true;
                    out.push(d);
                }
            }
            _ => {}
        }
    }
}

fn instantiate(
    doc: &Document,
    def: Node,
    call: Node,
    budget: &mut usize,
) -> Option<(String, Vec<(usize, usize)>)> {
    let params = def.child_by_field_name("params")?;
    let args = call.child_by_field_name("arguments")?;
    if def.has_error()
        || call.has_error()
        || params.named_child_count() != 1
        || args.named_child_count() != 1
    {
        return None;
    }
    let param = doc.source(params.named_child(0)?.child_by_field_name("name")?);
    let ty = doc.source(args.named_child(0).filter(|arg| arg.kind() == "constant")?);
    let body = def.child_by_field_name("body")?;
    *budget = budget.checked_sub(body.byte_range().len()).or_else(|| {
        Limits::hit("MACRO_API_BYTES");
        None
    })?;
    let mut text = String::new();
    let mut offset = body.start_byte();
    let mut offsets = vec![(0, offset)];
    for item in body.named_children(&mut body.walk()) {
        if item.kind() == "macro_content" {
            continue;
        }
        // Documentation examples can themselves contain {{ ... }}. They
        // are part of the displayed explanation and never evaluated here.
        let line = doc.text[..item.start_byte()].rsplit(['\r', '\n']).next()?;
        if line.trim_start().starts_with('#') {
            continue;
        }
        if item.kind() != "macro_expression"
            || item.named_child_count() != 1
            || doc.source(item.named_child(0)?) != param
            || doc.source(item).contains(['\r', '\n'])
        {
            return None;
        }
        *budget = budget.checked_sub(ty.len()).or_else(|| {
            Limits::hit("MACRO_API_BYTES");
            None
        })?;
        text.push_str(&doc.text[offset..item.start_byte()]);
        text.push_str(ty);
        offset = item.end_byte();
        offsets.push((text.len(), offset));
    }
    text.push_str(&doc.text[offset..body.end_byte()]);
    Some((text, offsets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Summary;

    const URI: &str = "file:///sdk/compiler/crystal/macros.cr";

    fn selected<'a>(doc: &'a Document, method: &Declaration) -> &'a str {
        let span = method.selection;
        &doc.text[doc.byte_offset(span.start).unwrap()..doc.byte_offset(span.end).unwrap()]
    }

    #[test]
    fn public_types_keep_their_original_docs_and_source_locations_when_reopened() {
        let source = r#"class StringLiteral; end
module Crystal::Macros
  # A macro string.
  class StringLiteral < ASTNode; end
  abstract class ASTNode
    def id : MacroId; end
  end
  private class Hidden < ASTNode; end
  class StringLiteral
    def upcase : StringLiteral; end
  end
end"#;
        let doc = Document::new(&mut crate::parser(), source.into(), 0);
        let api = MacroApi::collect(&doc, URI, &Default::default());
        let types = api.types();
        assert_eq!(
            types
                .iter()
                .map(|(_, d)| d.name.as_str())
                .collect::<Vec<_>>(),
            ["ASTNode", "StringLiteral"]
        );
        for ty in [
            "StringLiteral",
            "Crystal::Macros::StringLiteral",
            "::Crystal::Macros::StringLiteral",
        ] {
            let (uri, d) = api.type_decl(ty).unwrap();
            assert_eq!(uri, URI);
            assert_eq!(d.owner(), MODULE);
            assert_eq!(d.documentation.as_deref(), Some("A macro string."));
            assert_eq!(d.signature, "class StringLiteral < ASTNode");
            assert_eq!(selected(&doc, d), "StringLiteral");
            assert_eq!(d.selection.start.line, 3);
        }
        assert!(api.type_decl("Hidden").is_none());
        assert!(api.type_decl("Other::StringLiteral").is_none());
        assert_eq!(api.methods("StringLiteral").len(), 2);
    }

    #[test]
    fn members_keep_overloads_and_inherit_documented_methods_through_intermediate_types() {
        let source = r#"module Crystal::Macros
  def compare_versions(a : StringLiteral, b : StringLiteral) : NumberLiteral; end
  abstract class ASTNode
    # Keep my text.
    def stringify : StringLiteral; end
    def __crystal_pseudo_is_a?(type : TypeNode) : BoolLiteral; end
    def id : MacroId; end
  end
  abstract class UnaryExpression < ASTNode
    def exp : ASTNode; end
  end
  class Not < UnaryExpression
    def id : MacroId; end
    def id(arg : StringLiteral) : StringLiteral; end
    private def hidden; end
  end
end
class Not
  def runtime_only; end
end"#;
        let doc = Document::new(&mut crate::parser(), source.into(), 0);
        let paths = Default::default();
        let api = MacroApi::collect(&doc, URI, &paths);
        assert_eq!(api.methods("")[0].1.name, "compare_versions");
        assert!(api.methods("Missing").is_empty());
        assert!(api.is_a("Not", "Not"));
        assert!(api.is_a("::Crystal::Macros::Not", "UnaryExpression"));
        assert!(api.is_a("Not", "Crystal::Macros::ASTNode"));
        assert!(!api.is_a("ASTNode", "Not"));
        assert!(!api.is_a("Unknown", "ASTNode"));
        assert!(!api.is_a("", "Crystal::Macros"));
        let items = api.methods("::Crystal::Macros::Not");
        assert_eq!(
            items
                .iter()
                .map(|(uri, d)| {
                    assert_eq!(*uri, URI);
                    d.name.as_str()
                })
                .collect::<Vec<_>>(),
            ["id", "id", "exp", "stringify", "is_a?"]
        );
        assert_eq!(items[3].1.documentation.as_deref(), Some("Keep my text."));
        assert_eq!(
            items[3].1.ty,
            Some(Summary::Named(paths.typed("StringLiteral")))
        );
        assert_eq!(selected(&doc, items[4].1), "__crystal_pseudo_is_a?");
        assert_eq!(
            items[4].1.signature,
            "def is_a?(type : TypeNode) : BoolLiteral"
        );
    }

    #[test]
    fn shared_declarations_bind_the_concrete_node_and_point_at_the_template_name() {
        let source = r#"private macro shared(kind)
  # Normalize this node.
  def normalize(*, lower : BoolLiteral = false) : {{kind}}
  end
  # {{ "literal".to_utf16 }}
  def parts : ArrayLiteral({{kind}}); end; def label : {{kind}}; end
end
module Crystal::Macros
  abstract class ASTNode
    def id : MacroId; end
  end
  class MacroId < ASTNode
    shared MacroId
  end
  class StringLiteral < ASTNode
    shared(StringLiteral)
  end
end"#;
        let doc = Document::new(&mut crate::parser(), source.replace('\n', "\r\n"), 0);
        let paths = Default::default();
        let api = MacroApi::collect(&doc, URI, &paths);
        for node in ["MacroId", "StringLiteral"] {
            let items = api.methods(node);
            let find = |name| items.iter().find(|(_, d)| d.name == name).unwrap().1;
            let d = find("normalize");
            assert_eq!(d.owner(), format!("Crystal::Macros::{node}"));
            assert_eq!(d.ty, Some(Summary::Named(paths.typed(node))));
            assert_eq!(d.documentation.as_deref(), Some("Normalize this node."));
            assert_eq!(selected(&doc, d), "normalize");
            assert_eq!(d.parameters[0].name, "lower");
            assert_eq!(
                find("parts").ty,
                Some(Summary::Named(
                    paths.typed(&format!("ArrayLiteral({node})"))
                ))
            );
            assert_eq!(selected(&doc, find("parts")), "parts");
            let label = find("label");
            assert_eq!(selected(&doc, label), "label");
            assert!(doc.text[label.start..].starts_with("def label"));
            assert_eq!(
                find("parts").documentation.as_deref(),
                Some("{{ \"literal\".to_utf16 }}")
            );
            assert_eq!(find("id").owner(), "Crystal::Macros::ASTNode");
        }
    }

    #[test]
    fn unsupported_helpers_and_cyclic_parents_do_not_hide_explicit_methods() {
        let source = r#"private macro conditional(kind)
  {% if enabled? %}
    def maybe : {{kind}}; end
  {% end %}
end
module Crystal::Macros
  class ArrayLiteral < Parent
    conditional ArrayLiteral
    def first : ASTNode; end
  end
  class Parent < ArrayLiteral
    def empty? : BoolLiteral; end
  end
end"#;
        let doc = Document::new(&mut crate::parser(), source.into(), 0);
        let api = MacroApi::collect(&doc, URI, &Default::default());
        assert_eq!(
            api.type_decl("ArrayLiteral(StringLiteral)").unwrap().1.name,
            "ArrayLiteral"
        );
        assert!(api.is_a("ArrayLiteral(StringLiteral)", "Parent"));
        assert!(!api.is_a("ArrayLiteral(StringLiteral)", "Unrelated"));
        let items = api.methods("ArrayLiteral(StringLiteral)");
        assert_eq!(
            items
                .iter()
                .map(|(_, d)| d.name.as_str())
                .collect::<Vec<_>>(),
            ["first", "empty?"]
        );
    }
}
