//! Harvest declaration-level macro calls and hooks during indexing.
//! Expansion runs later, against the declarations from all reachable files.
use super::{Document, Node, Span};
use microlite_types::traced_type;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Site {
    // Source declarations provisionally synthesized for this call.
    pub fallback: std::ops::Range<usize>,
    pub owner: String,
    pub name: Option<String>,
    pub hook: Option<String>,
    pub start: usize,
    pub nodoc: bool,
    pub anchor: Span,
    pub origin: (usize, usize),
    pub code: Box<str>,
}

impl Site {
    pub fn same_input(&self, other: &Self) -> bool {
        self.code == other.code
            && self.owner == other.owner
            && self.name == other.name
            && self.hook == other.hook
            && self.nodoc == other.nodoc
    }

    pub fn finished(&self) -> bool {
        self.hook.is_some() && self.name.as_deref() == Some("finished")
    }

    pub(super) fn collect(
        doc: &Document,
        node: Node,
        owner: &str,
        incomplete: &mut std::collections::BTreeSet<String>,
    ) -> Option<Self> {
        let mut hook = None;
        let mut superclass = None;
        let child;
        let mut owner = owner;
        let (anchor, name) = match node.kind() {
            "identifier" => (node, Some(doc.source(node))),
            "call" => {
                if node.child_by_field_name("receiver").is_some_and(|r| {
                    !matches!(r.kind(), "constant" | "self" | "generic_instance_type")
                }) {
                    return None;
                }
                let name = node.child_by_field_name("method")?;
                (name, Some(doc.source(name)))
            }
            "macro_if" | "macro_unless" | "macro_for" | "macro_begin" | "macro_expression" => {
                (node.child(0)?, None)
            }
            "class_def" | "struct_def" => {
                let parent = node.child_by_field_name("superclass")?;
                let name = node.child_by_field_name("name")?;
                let id = if name.kind() == "generic_type" {
                    name.named_child(0)?
                } else {
                    name
                };
                child = super::qualify(owner, doc.source(id));
                owner = &child;
                superclass = Some(parent);
                hook = Some(doc.source(parent).into());
                (id, Some("inherited"))
            }
            "include" | "extend" => {
                let target = node.named_child(0)?;
                hook = Some(traced_type!(doc.source(target)).into());
                (
                    target,
                    Some(if node.kind() == "include" {
                        "included"
                    } else {
                        "extended"
                    }),
                )
            }
            "macro_def" => {
                let id = node.child_by_field_name("name")?;
                if doc.source(id) != "finished" {
                    return None;
                }
                hook = Some(owner.to_owned());
                (id, Some("finished"))
            }
            _ => return None,
        };
        let checked = if hook.is_some() { anchor } else { node };
        // An inherited hook reads the type header. A recovered dot inside a
        // method belongs to that method, even when the type spans the file.
        let last = superclass.unwrap_or(node);
        if checked.has_error()
            || checked.is_missing()
            || superclass.is_some_and(|n| n.has_error() || n.is_missing())
            || doc.code_end(checked.start_byte())? < checked.end_byte()
            || last
                .next_named_sibling()
                .is_some_and(|s| s.is_error() && s.start_position().row == last.end_position().row)
            || doc
                .recovered_dots
                .iter()
                .any(|&pos| (node.start_byte()..=last.end_byte()).contains(&pos))
        {
            let source = doc.source(checked);
            incomplete.insert(if escapes_owner(source) || source.contains("{{") {
                String::new()
            } else {
                owner.to_owned()
            });
            return None;
        }
        let code = if hook.is_some() {
            name?
        } else {
            doc.source(node)
        };
        Some(Self {
            fallback: 0..0,
            owner: owner.into(),
            name: name.map(Into::into),
            hook,
            start: node.start_byte(),
            nodoc: super::doc_comment(doc, node).1,
            anchor: doc.span(anchor),
            origin: crate::document::crystal_position(
                doc,
                node.start_byte(),
                node.start_position(),
            ),
            code: code.into(),
        })
    }
}

// A relative declaration can only reopen its enclosing namespace or
// a descendant. A require or an absolute reopening can affect any owner.
pub fn escapes_owner(source: &str) -> bool {
    if source.contains("require") {
        return true;
    }
    if !source.contains("::") {
        return false;
    }
    let mut words = source
        .split(|c: char| !c.is_alphanumeric() && c != ':' && c != '_')
        .filter(|s| !s.is_empty());
    while let Some(word) = words.next() {
        if matches!(word, "class" | "struct" | "module" | "lib")
            && words.next().is_some_and(|w| w.starts_with("::"))
        {
            return true;
        }
    }
    false
}
