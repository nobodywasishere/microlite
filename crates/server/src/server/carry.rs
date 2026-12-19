//! Carry a file's cached types across an edit confined to method bodies.
//! Locals and parameters are scoped to their method, and calls to other
//! methods go through the file's declarations, which the caller checks are
//! observably unchanged. Instance and class variable types come from
//! declarations too, but an edited method that writes one keeps nothing,
//! in case their types ever combine assignments from every method.
use crate::document::Document;
use std::collections::HashSet;
use tree_sitter::{Node, Tree};

/// Node ids of the new tree whose cached types remain valid, or None when
/// the edit can affect the whole file.
pub(super) fn reusable(old: &Tree, doc: &Document) -> Option<HashSet<usize>> {
    if !doc.recovered_dots.is_empty() || doc.template.is_some() {
        return None;
    }
    let new = &doc.tree;
    let (start, old_end, new_end) = doc.last_edit?;
    // The text that changed, and anything the reparse restructured.
    let mut ranges = vec![(start, new_end)];
    ranges.extend(
        doc.edited
            .as_ref()?
            .changed_ranges(new)
            .map(|r| (r.start_byte, r.end_byte)),
    );
    let mut edited = HashSet::new();
    for (from, to) in ranges {
        let def = enclosing_method(new.root_node(), from, to)?;
        if writes_fields(def) {
            return None;
        }
        edited.insert(def.id());
    }
    if writes_fields(enclosing_method(old.root_node(), start, old_end)?) {
        return None;
    }
    let mut keep = HashSet::new();
    let mut pending = vec![new.root_node()];
    while let Some(node) = pending.pop() {
        if edited.contains(&node.id()) {
            continue;
        }
        keep.insert(node.id());
        pending.extend(node.children(&mut node.walk()));
    }
    Some(keep)
}

/// The old and new text of the methods an edit changed, or None when it
/// reached outside method bodies.
pub(super) fn edited_region(old: &Tree, old_text: &str, doc: &Document) -> Option<String> {
    if !doc.recovered_dots.is_empty() || doc.template.is_some() {
        return None;
    }
    let (start, old_end, new_end) = doc.last_edit?;
    let mut ranges = vec![(start, new_end)];
    ranges.extend(
        doc.edited
            .as_ref()?
            .changed_ranges(&doc.tree)
            .map(|r| (r.start_byte, r.end_byte)),
    );
    let mut text = String::new();
    for (from, to) in ranges {
        let def = enclosing_method(doc.tree.root_node(), from, to)?;
        text.push_str(&doc.text[def.byte_range()]);
        text.push('\n');
    }
    let def = enclosing_method(old.root_node(), start, old_end)?;
    text.push_str(old_text.get(def.byte_range())?);
    Some(text)
}

// The method whose body strictly contains the range, not its header.
fn enclosing_method(root: Node, from: usize, to: usize) -> Option<Node> {
    let mut node = root.descendant_for_byte_range(from, to.max(from))?;
    loop {
        if node.kind() == "method_def" {
            let body = node.child_by_field_name("body")?;
            return (body.start_byte() <= from && to <= node.end_byte().saturating_sub(3))
                .then_some(node);
        }
        node = node.parent()?;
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
