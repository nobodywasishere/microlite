//! The grammar keeps macro arms as raw template text. For a known version or
//! flag guard, parse the chosen literal code in its original lexical scope.
//! Keep the raw tree for editing, macros, diagnostics and conservative rename.
use crate::{document::Document, project::Target};
use std::ops::Range;

pub(crate) struct View {
    pub doc: Document,
    pub(crate) hidden: Vec<Range<usize>>,
    conditions: Vec<Range<usize>>,
}

impl View {
    pub fn document_at<'a>(&'a self, raw: &'a Document, byte: usize) -> Option<&'a Document> {
        if !self.hidden.iter().any(|range| range.contains(&byte)) {
            return Some(&self.doc);
        }
        // The projected tree erases guard expressions along with inactive
        // bodies. Only the expressions are editable in the original tree.
        self.conditions
            .iter()
            .any(|range| range.contains(&byte))
            .then_some(raw)
    }
}

impl Target {
    pub(crate) fn has_guards(doc: &Document) -> bool {
        doc.text.contains("{%")
            && (doc.text.contains("compare_versions") || doc.text.contains("flag?("))
    }

    pub(crate) fn view(&self, doc: &Document) -> Option<View> {
        if !Self::has_guards(doc) {
            return None;
        }

        let mut hidden = vec![];
        let mut conditions = vec![];
        let mut pending = vec![doc.tree.root_node()];
        while let Some(node) = pending.pop() {
            if matches!(node.kind(), "macro_if" | "macro_unless") {
                let Some(arm) = self.selected_arm(doc, node) else {
                    continue;
                };
                // Follow elsif headers directly, but descend into nested
                // guards only through the selected body below.
                let branches =
                    || std::iter::successors(Some(node), |n| n.child_by_field_name("else"));
                conditions.extend(
                    branches().filter_map(|n| {
                        n.child_by_field_name("cond").map(|cond| cond.byte_range())
                    }),
                );
                let Some(body) = arm else {
                    hidden.push(node.byte_range());
                    continue;
                };
                pending.push(body);
                // Splices can form part of an identifier. Keep these guards
                // in macro syntax and blank only the inactive bodies.
                if body
                    .named_children(&mut body.walk())
                    .any(|c| !matches!(c.kind(), "macro_content" | "macro_if" | "macro_unless"))
                {
                    hidden.extend(branches().filter_map(|n| {
                        let other = n
                            .child_by_field_name("then")
                            .or_else(|| n.child_by_field_name("body"))?;
                        (other != body).then(|| other.byte_range())
                    }));
                } else {
                    hidden.push(node.start_byte()..body.start_byte());
                    hidden.push(body.end_byte()..node.end_byte());
                }
            } else if !node.kind().starts_with("macro_") {
                pending.extend(
                    node.named_children(&mut node.walk())
                        .filter(|n| n.named_child_count() != 0),
                );
            }
        }
        if hidden.is_empty() {
            return None;
        }
        if hidden
            .iter()
            .any(|range| doc.text.get(range.clone()).is_none())
        {
            return None;
        }
        let selected = Document::project_guards(
            &mut crate::parser(),
            &doc.text,
            doc.version,
            doc.template.is_some(),
            &hidden,
        );
        Some(View {
            doc: selected,
            hidden,
            conditions,
        })
    }
}

impl Document {
    pub(crate) fn project_guards(
        parser: &mut tree_sitter::Parser,
        original: &str,
        version: i64,
        template: bool,
        hidden: &[Range<usize>],
    ) -> Self {
        // Leave line breaks and every byte offset in place. Restore the
        // original text after parsing so UTF-16 columns count the real input.
        let mut bytes = original.as_bytes().to_vec();
        for range in hidden {
            for ch in &mut bytes[range.clone()] {
                if !matches!(ch, b'\r' | b'\n') {
                    *ch = b' ';
                }
            }
        }
        let text = String::from_utf8(bytes).expect("validated guard boundaries");
        let mut selected = if template {
            Self::new_ecr(parser, text, version)
        } else {
            Self::new(parser, text, version)
        };
        if !hidden.is_empty() {
            original.clone_into(&mut selected.text);
        }
        selected
    }
}
