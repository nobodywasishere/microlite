use crate::document::Document;
use serde_json::{Value, json};
use tree_sitter::Node;

#[derive(Default)]
pub struct Index {
    pub declarations: Vec<Declaration>,
    pub requires: Vec<String>,
}

pub struct Declaration {
    pub name: String,
    pub owner: String,
    pub kind: u8,
    pub class_method: bool,
    pub signature: String,
    pub ty: Option<String>,
    pub range: Value,
    pub selection: Value,
}

impl Declaration {
    pub fn is_type(&self) -> bool {
        matches!(self.kind, 2 | 5 | 10 | 23)
    }

    pub fn qualified(&self) -> String {
        qualify(&self.owner, &self.name)
    }

    pub fn symbol(&self) -> Value {
        json!({"name":self.name,"kind":self.kind,"detail":self.signature,
            "range":self.range,"selectionRange":self.selection})
    }
}

pub fn qualify(owner: &str, name: &str) -> String {
    if owner.is_empty() || name.starts_with("::") {
        name.trim_start_matches("::").to_owned()
    } else {
        format!("{owner}::{name}")
    }
}

pub fn declared_type<'a>(doc: &'a Document, node: Node) -> Option<&'a str> {
    let mut cursor = node.walk();
    let mut types = node
        .children_by_field_name("type", &mut cursor)
        .filter(|n| n.is_named());
    let first = types.next()?;
    let end = types.last().unwrap_or(first);
    Some(&doc.text[first.start_byte()..end.end_byte()])
}

pub fn literal_type(node: Node) -> Option<&'static str> {
    Some(match node.kind() {
        "string" => "String",
        "char" => "Char",
        "boolean" | "true" | "false" => "Bool",
        "nil" => "Nil",
        "symbol" => "Symbol",
        _ => return None,
    })
}

impl Index {
    pub fn collect(doc: &Document) -> Self {
        let mut index = Self::default();
        index.visit(doc, doc.tree.root_node(), "");
        index
    }

    fn visit(&mut self, doc: &Document, node: Node, owner: &str) {
        let kind = match node.kind() {
            "require" => {
                if let Some(path) = node.named_child(0) {
                    let path = doc.source(path);
                    if let Some(path) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
                        self.requires.push(path.to_string());
                    }
                }
                return;
            }
            "class_def" => 5,
            "struct_def" => 23,
            "enum_def" => 10,
            "module_def" => 2,
            "method_def" | "abstract_method_def" => 6,
            "macro_def" => 12,
            "type_declaration" | "param" => 8,
            "expressions" | "visibility_modifier" | "ERROR" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.visit(doc, child, owner);
                }
                return;
            }
            _ => return,
        };
        let field = if node.kind() == "type_declaration" {
            "var"
        } else {
            "name"
        };
        let Some(name) = node.child_by_field_name(field) else {
            return;
        };
        if name.is_missing()
            || (kind == 8 && (name.kind() != "instance_var" || declared_type(doc, node).is_none()))
        {
            return;
        }
        let mut id = name;
        if name.kind() == "generic_type"
            && let Some(base) = name.named_child(0)
        {
            id = base;
        }
        let class = node.child_by_field_name("class");
        let signature = doc
            .source(node)
            .lines()
            .next()
            .unwrap_or("")
            .trim_end_matches(';');
        let body = node.child_by_field_name("body");
        let ty = declared_type(doc, node).map(str::to_owned).or_else(|| {
            if kind != 6 {
                return None;
            }
            let body = body?;
            if body.named_child_count() != 1 {
                return None;
            }
            literal_type(body.named_child(0)?).map(str::to_owned)
        });
        let declaration = Declaration {
            name: doc.source(id).to_string(),
            owner: match class.map(|n| doc.source(n)) {
                Some(target) if target != "self" => qualify(owner, target),
                _ => owner.to_string(),
            },
            kind,
            class_method: class.is_some(),
            signature: signature.to_string(),
            ty,
            range: doc.range(node),
            selection: doc.range(id),
        };
        let nested = declaration.is_type().then(|| declaration.qualified());
        self.declarations.push(declaration);
        if kind == 6
            && class.is_none()
            && let Some(params) = node.child_by_field_name("params")
        {
            let mut cursor = params.walk();
            for param in params.named_children(&mut cursor) {
                if param.kind() == "param" {
                    self.visit(doc, param, owner);
                }
            }
        }
        if let (Some(owner), Some(body)) = (nested, body) {
            self.visit(doc, body, &owner);
        }
    }
}

#[test]
fn index_uses_owners_and_real_source_spans() {
    let doc = Document::new(
        &mut crate::parser(),
        "require \"./user\"\nmodule App\n class User\n def name : String\n \"hi\"\n end\n end\nend"
            .into(),
        1,
    );
    let index = Index::collect(&doc);
    assert_eq!(index.requires, ["./user"]);
    assert_eq!(
        index.declarations.len(),
        3,
        "{}",
        doc.tree.root_node().to_sexp()
    );
    let name = &index.declarations[2];
    assert_eq!(name.owner, "App::User");
    assert_eq!(name.ty.as_deref(), Some("String"));
    assert_eq!(name.selection["start"]["character"], 5);
}
