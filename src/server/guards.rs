//! The grammar keeps macro arms as raw template text. For a known version or
//! flag guard, parse the chosen literal code in its original lexical scope.
//! Keep the raw tree for editing, macros, diagnostics and conservative rename.
use crate::{document::Document, project::Target};
use std::ops::Range;

pub(crate) struct View {
    pub doc: Document,
    hidden: Vec<Range<usize>>,
}

impl View {
    pub fn hidden(&self, byte: usize) -> bool {
        self.hidden.iter().any(|range| range.contains(&byte))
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
        let mut pending = vec![doc.tree.root_node()];
        while let Some(node) = pending.pop() {
            if matches!(node.kind(), "macro_if" | "macro_unless") {
                let Some(arm) = self.selected_arm(doc, node) else {
                    continue;
                };
                let Some(body) = arm else {
                    hidden.push(node.byte_range());
                    continue;
                };
                // Other splices can form part of a token. Never parse half
                // a generated identifier as a literal method or local.
                if body
                    .named_children(&mut body.walk())
                    .any(|c| !matches!(c.kind(), "macro_content" | "macro_if" | "macro_unless"))
                {
                    continue;
                }
                hidden.push(node.start_byte()..body.start_byte());
                hidden.push(body.end_byte()..node.end_byte());
                pending.push(body);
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
        // Leave line breaks and every byte offset in place. Restore the
        // original text after parsing so UTF-16 columns count the real input.
        let mut bytes = doc.text.as_bytes().to_vec();
        for range in &hidden {
            for ch in &mut bytes[range.clone()] {
                if !matches!(ch, b'\r' | b'\n') {
                    *ch = b' ';
                }
            }
        }
        let text = String::from_utf8(bytes).ok()?;
        let mut parser = crate::parser();
        let mut selected = if doc.template.is_some() {
            Document::new_ecr(&mut parser, text, doc.version)
        } else {
            Document::new(&mut parser, text, doc.version)
        };
        selected.text.clone_from(&doc.text);
        Some(View {
            doc: selected,
            hidden,
        })
    }
}
