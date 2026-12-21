//! Crystal emits a zero-argument predicate for each literal enum member.
//! The generated method points at that member, even for assigned values.
use super::{Document, Index, Node, Summary};
use crate::DeclarationKind;
use std::collections::BTreeMap;

// Match String#underscore, including HTTPStatus, HTTP_CLIENT and I2C.
fn predicate(member: &str) -> String {
    let mut chars = member.chars().peekable();
    let mut prev = '_';
    let mut name = String::with_capacity(member.len() + 1);
    while let Some(c) = chars.next() {
        if c.is_uppercase()
            && (prev.is_lowercase()
                || prev.is_numeric()
                || (prev.is_uppercase() && chars.peek().is_some_and(|c| c.is_lowercase())))
        {
            name.push('_');
        }
        name.extend(c.to_lowercase());
        prev = c;
    }
    name.push('?');
    name
}

fn flags(doc: &Document, node: Node) -> bool {
    std::iter::successors(node.prev_named_sibling(), |n| n.prev_named_sibling())
        .take_while(|n| matches!(n.kind(), "annotation" | "comment"))
        .any(|n| {
            n.kind() == "annotation"
                && n.named_child(0)
                    .is_some_and(|name| matches!(doc.source(name), "Flags" | "::Flags"))
        })
}

impl Index {
    // The compiler compares both spellings with String#underscore. Check
    // the members themselves, since a predicate can be overridden or absent.
    pub fn accepts_symbol(&self, owner: &str, word: &str) -> bool {
        self.constants.get(owner).is_some_and(|ids| {
            ids.iter().any(|&id| {
                let decl = &self.declarations[id];
                if decl.kind != DeclarationKind::Enum {
                    return false;
                }
                let wanted = predicate(word);
                self.declarations[id + 1..]
                    .iter()
                    .take(decl.descendants)
                    .any(|d| {
                        d.kind == DeclarationKind::EnumMember
                            && d.owner() == owner
                            && predicate(&d.name) == wanted
                    })
            })
        })
    }

    pub(super) fn implicit_enum_methods(
        &mut self,
        doc: &Document,
        node: Node,
        body: Node,
        id: Node,
        owner: &str,
    ) {
        let mut readers = BTreeMap::new();
        for member in body.named_children(&mut body.walk()) {
            let name = match member.kind() {
                "constant" => member,
                "const_assign" => match member.child_by_field_name("lhs") {
                    Some(lhs) => lhs,
                    None => continue,
                },
                _ => continue,
            };
            if !name.has_error() {
                // If spellings collide, the last matching member wins.
                readers.insert(predicate(doc.source(name)), (name, "Bool"));
            }
        }
        if readers.is_empty() {
            return;
        }
        // Enum#value delegates to the compiler's reader for the actual
        // backing integer. A reopening with no members adds no reader.
        let backing = id
            .parent()
            .and_then(|node| super::declared_spelling(doc, node))
            .unwrap_or("Int32");
        readers.insert("value".into(), (id, backing));
        let previous_doc = self.last_doc;
        if flags(doc, node) {
            // Implicit None and All map to the enum. Only None gets a
            // predicate; explicitly written members use their own locations.
            for name in ["None", "All"] {
                if self.constants.contains_key(&super::qualify(owner, name)) {
                    continue;
                }
                self.declare_as(doc, id, id, owner, DeclarationKind::EnumMember, Some(name));
                let d = self.declarations.last_mut().unwrap();
                d.generated = true;
                d.signature = name.into();
                if name == "None" {
                    readers.insert("none?".into(), (id, "Bool"));
                }
            }
        }
        if let Some(methods) = self.methods.get(owner) {
            for &i in methods {
                let d = &self.declarations[i];
                if d.kind == DeclarationKind::Method
                    && !d.class_method
                    && d.parameters.is_empty()
                    && !d.yields
                {
                    readers.remove(&d.name);
                }
            }
        }
        for (name, (member, ty)) in readers {
            self.declare_as(
                doc,
                member,
                member,
                owner,
                DeclarationKind::Method,
                Some(&name),
            );
            let d = self.declarations.last_mut().unwrap();
            d.generated = true;
            d.implicit_enum_method = true;
            d.signature = format!("def {name} : {ty}");
            d.ty = Some(Summary::Named(self.paths.typed(ty)));
        }
        self.last_doc = previous_doc;
    }
}
