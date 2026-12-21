//! Carry a file's cached types across an edit confined to method bodies.
//! Locals and parameters are scoped to their method, and calls to other
//! methods go through the file's declarations, which the caller checks are
//! observably unchanged. Instance and class variable types come from
//! declarations too, but an edited method that writes one keeps nothing,
//! in case their types ever combine assignments from every method.
use crate::document::Document;
use std::collections::HashSet;
use tree_sitter::{Node, Tree};

/// Proof that the old and new text, including any syntax restructured by
/// the edit, belong to the same method body.
pub(super) struct BodyEdit<'a> {
    before: Node<'a>,
    after: Node<'a>,
    old_text: &'a str,
    doc: &'a Document,
}

impl<'a> BodyEdit<'a> {
    pub(super) fn new(old: &'a Tree, old_text: &'a str, doc: &'a Document) -> Option<Self> {
        if old.root_node().has_error() {
            return None;
        }
        let (start, old_end, new_end) = doc.last_edit?;
        let before = Document::enclosing_method(old.root_node(), start, old_end)?;
        let after = doc.edited_method()?;
        if before.start_byte() != after.start_byte()
            || before.end_byte() - old_end != after.end_byte() - new_end
        {
            return None;
        }
        Some(Self {
            before,
            after,
            old_text: old_text.get(before.byte_range())?,
            doc,
        })
    }

    pub(super) fn texts(&self) -> [&str; 2] {
        [self.old_text, self.doc.source(self.after)]
    }

    /// Node ids outside the affected method in the new tree.
    pub(super) fn reusable(&self) -> Option<HashSet<usize>> {
        if writes_fields(self.before) || writes_fields(self.after) {
            return None;
        }
        let mut keep = HashSet::new();
        let mut pending = vec![self.doc.tree.root_node()];
        while let Some(node) = pending.pop() {
            if node == self.after {
                continue;
            }
            keep.insert(node.id());
            pending.extend(node.children(&mut node.walk()));
        }
        Some(keep)
    }
}

fn writes_fields(def: Node) -> bool {
    let mut pending = vec![def];
    while let Some(node) = pending.pop() {
        if matches!(node.kind(), "instance_var" | "class_var")
            && node.parent().is_some_and(|p| p.kind().contains("assign"))
        {
            return true;
        }
        pending.extend(node.children(&mut node.walk()));
    }
    false
}
