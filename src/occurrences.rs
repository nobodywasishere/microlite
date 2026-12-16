//! Closed workspace files retain compact candidate offsets, never trees.
//! A hash hit is only a prefilter. Check the spelling and resolve the actual
//! token in its current project before returning any locations.
use crate::document::Document;
use std::hash::{DefaultHasher, Hasher};
use tree_sitter::{Point, Range};

pub(crate) struct Source {
    pub text: String,
    pub guarded: bool,
    pub template: bool,
    methods: Box<[Range]>,
    words: Box<[(u32, u32)]>,
    // Offsets of the method, receiver start/end and lexical namespace.
    calls: Box<[[u32; 4]]>,
    scopes: Vec<String>,
}

fn hash(name: &str) -> u32 {
    let mut h = DefaultHasher::new();
    h.write(name.as_bytes());
    h.finish() as u32
}

impl Source {
    pub fn collect(doc: Document) -> Self {
        let mut words = Vec::new();
        let mut calls = Vec::new();
        let mut scopes = Vec::new();
        let mut methods = Vec::<Range>::new();
        let can_skip = doc.template.is_none()
            && !doc.tree.root_node().has_error()
            && doc.recovered_dots.is_empty();
        let mut cursor = doc.tree.walk();
        loop {
            let node = cursor.node();
            if can_skip && node.kind() == "method_def" {
                let outer = node
                    .parent()
                    .filter(|p| p.kind() == "visibility_modifier")
                    .unwrap_or(node);
                // Only remove whole statements. Never cut through a macro,
                // attribute, expression, or an already recorded outer method.
                if outer.parent().is_some_and(|p| p.kind() == "expressions")
                    && outer
                        .prev_named_sibling()
                        .is_none_or(|p| p.kind() != "annotation")
                    && methods
                        .last()
                        .is_none_or(|n| n.end_byte <= outer.start_byte())
                {
                    methods.push(outer.range());
                }
            }
            if can_skip
                && node.kind() == "call"
                && let Some(recv) = node.child_by_field_name("receiver")
                && matches!(recv.kind(), "constant" | "generic_instance_type")
                && let Some(method) = node.child_by_field_name("method")
                && method.kind() == "identifier"
            {
                let scope = doc.lexical_owner(recv);
                if scopes.last() != Some(&scope) {
                    scopes.push(scope);
                }
                calls.push([
                    method.start_byte() as u32,
                    recv.start_byte() as u32,
                    recv.end_byte() as u32,
                    (scopes.len() - 1) as u32,
                ]);
            }
            if matches!(
                node.kind(),
                "constant" | "identifier" | "instance_var" | "class_var" | "operator"
            ) {
                let raw = doc.source(node);
                let mut at = node.start_byte();
                for part in raw.split("::") {
                    let word = part.trim_start_matches('.').trim_start();
                    if !word.is_empty() {
                        words.push((hash(word), (at + part.len() - word.len()) as u32));
                    }
                    at += part.len() + 2;
                }
            }
            if node.is_named() && cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    words.sort_unstable();
                    words.dedup();
                    calls.sort_unstable();
                    return Self {
                        guarded: crate::project::Target::has_guards(&doc),
                        template: doc.template.is_some(),
                        text: doc.text,
                        scopes,
                        calls: calls.into_boxed_slice(),
                        methods: methods.into_boxed_slice(),
                        words: words.into_boxed_slice(),
                    };
                }
            }
        }
    }

    // Tree-sitter can omit entire unrelated methods while preserving the
    // original byte and point coordinates. Retry with the whole document
    // when a caller needs the other bodies or parsing requires recovery.
    pub fn project(
        &self,
        parser: &mut tree_sitter::Parser,
        candidates: &[usize],
    ) -> Option<Document> {
        let mut ranges = Vec::new();
        let (mut start_byte, mut start_point) = (0, Point::new(0, 0));
        let mut omitted = 0;
        for method in &self.methods {
            let first = candidates.partition_point(|&at| at < method.start_byte);
            if candidates
                .get(first)
                .is_some_and(|&at| at < method.end_byte)
            {
                continue;
            }
            if start_byte < method.start_byte {
                ranges.push(Range {
                    start_byte,
                    start_point,
                    end_byte: method.start_byte,
                    end_point: method.start_point,
                });
            }
            omitted += method.end_byte - method.start_byte;
            (start_byte, start_point) = (method.end_byte, method.end_point);
        }
        if omitted <= self.text.len() / 2 {
            return None;
        }
        ranges.push(Range {
            start_byte,
            start_point,
            end_byte: u32::MAX as usize,
            end_point: Point::new(u32::MAX as usize, u32::MAX as usize),
        });
        parser.set_included_ranges(&ranges).ok()?;
        let doc = Document::new(parser, self.text.clone(), 0);
        parser.set_included_ranges(&[]).expect("reset input ranges");
        (!doc.tree.root_node().has_error() && doc.recovered_dots.is_empty()).then_some(doc)
    }

    pub fn class_call(&self, at: usize) -> Option<(&str, &str)> {
        let i = self
            .calls
            .binary_search_by_key(&(at as u32), |c| c[0])
            .ok()?;
        let [_, start, end, scope] = self.calls[i];
        Some((
            &self.scopes[scope as usize],
            &self.text[start as usize..end as usize],
        ))
    }

    pub fn candidates(&self, name: &str) -> Vec<usize> {
        let key = hash(name);
        let start = self.words.partition_point(|&(id, _)| id < key);
        self.words[start..]
            .iter()
            .take_while(|&&(id, _)| id == key)
            .map(|&(_, byte)| byte as usize)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_parsing_keeps_the_candidate_and_resets_the_shared_parser() {
        let text = "class A\n private def other\n  \"💎\"\n  1 + 2 + 3 + 4 + 5 + 6 + 7 + 8\n end\n def show\n  render\n end\nend";
        let mut parser = crate::parser();
        let source = Source::collect(Document::new(&mut parser, text.into(), 0));
        let candidates = source.candidates("render");
        let projection = source.project(&mut parser, &candidates).unwrap();
        let node = |doc: &Document, name: &str| {
            let byte = text.find(name).unwrap();
            let n = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(byte, byte + name.len())
                .unwrap();
            doc.source(n) == name
        };
        assert!(node(&projection, "render"));
        assert!(!node(&projection, "other"));
        let full = Document::new(&mut parser, text.into(), 0);
        assert!(node(&full, "other"));
        assert!(node(&full, "render"));
    }
}
