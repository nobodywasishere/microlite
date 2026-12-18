//! The grammar keeps macro arms as raw template text. For a known version or
//! flag guard, parse the chosen literal code in its original lexical scope.
//! Keep the raw tree for editing, macros, diagnostics and conservative rename.
use crate::{document::Document, macros::CompilerTarget, target::Target};
use std::ops::Range;

pub struct View {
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

    pub fn select(target: &Target, doc: &Document) -> Option<Self> {
        if !doc.has_guards() {
            return None;
        }

        let mut hidden = vec![];
        let mut conditions = vec![];
        let mut pending = vec![doc.tree.root_node()];
        while let Some(node) = pending.pop() {
            if matches!(node.kind(), "macro_if" | "macro_unless") {
                let Some(arm) = target.selected_arm(doc, node) else {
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
        Some(Self {
            doc: selected,
            hidden,
            conditions,
        })
    }
}

#[test]
fn deferred_methods_keep_the_selected_arm_after_the_tree_is_dropped() {
    use crate::index::{Index, Summary};

    let src = format!(
        "def mode\n{}{{% if flag?(:preview) %}}\n  :new\n{{% else %}}\n  false\n{{% end %}}\nend",
        "  1\n".repeat(72)
    );
    let doc = Document::new(&mut crate::parser(), src, 0);
    for (preview, expected) in [(false, "Bool"), (true, "Symbol")] {
        let mut target = Target::default();
        if preview {
            target.flags.push("preview".into());
        }
        let idx = Index::collect(&View::select(&target, &doc).unwrap().doc);
        let d = &idx.declarations[0];
        assert!(d.summary_limited);
        assert!(matches!(d.summary(), (Some(Summary::Named(t)), false) if t.as_str()==expected));
    }
}
