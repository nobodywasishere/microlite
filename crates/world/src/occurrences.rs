//! Closed workspace files retain compact candidate offsets, never trees.
//! A hash hit is only a prefilter. Check the spelling and resolve the actual
//! token in its current project before returning any locations.
use crate::{View, document::Document, syntax::word, target::Target};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};
use tree_sitter::{Point, Range};

#[derive(serde::Serialize, serde::Deserialize)]
struct Selection {
    #[serde(skip)]
    target: Target,
    hidden: Vec<std::ops::Range<usize>>,
}

// Restore text and target from the host. Neither belongs in the snapshot.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Source {
    #[serde(skip)]
    pub text: String,
    selection: Option<Box<Selection>>,
    pub format: crate::syntax::ecr::Format,
    #[serde(with = "method_ranges")]
    methods: Box<[Range]>,
    words: Box<[(u32, u32)]>,
    // Offsets of the method, receiver start/end and lexical namespace.
    calls: Box<[[u32; 4]]>,
    scopes: Vec<String>,
}

// Tree-sitter ranges use byte columns, unlike the UTF-16 declaration spans.
mod method_ranges {
    use super::{Point, Range};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(ranges: &[Range], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(ranges.iter().map(|r| {
            [
                r.start_byte,
                r.end_byte,
                r.start_point.row,
                r.start_point.column,
                r.end_point.row,
                r.end_point.column,
            ]
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Box<[Range]>, D::Error> {
        Ok(Vec::<[usize; 6]>::deserialize(d)?
            .into_iter()
            .map(|[start_byte, end_byte, a, b, c, d]| Range {
                start_byte,
                end_byte,
                start_point: Point::new(a, b),
                end_point: Point::new(c, d),
            })
            .collect())
    }
}

fn hash(name: &str) -> u32 {
    let mut h = DefaultHasher::new();
    h.write(name.as_bytes());
    h.finish() as u32
}

// A file appears at most once per spelling. Unsaved buffers and rename
// are always searched directly. A hash collision only adds a candidate.
#[derive(Default)]
pub struct Spellings(HashMap<u32, Vec<Arc<str>>>);

impl Spellings {
    pub fn remove(&mut self, uri: &str, source: &Source) {
        for key in source.keys() {
            if let Some(files) = self.0.get_mut(&key) {
                files.retain(|file| file.as_ref() != uri);
                if files.is_empty() {
                    self.0.remove(&key);
                }
            }
        }
    }

    pub fn insert(&mut self, uri: &str, source: &Source) {
        let path: Arc<str> = uri.into();
        for key in source.keys() {
            self.0.entry(key).or_default().push(path.clone());
        }
    }

    pub fn files(&self, name: &str) -> Option<impl Iterator<Item = &str>> {
        let stem = name.strip_suffix(['?', '!']).unwrap_or(name);
        if stem.is_empty() || !stem.chars().all(word) {
            return None;
        }
        Some(
            self.0
                .get(&hash(name))
                .into_iter()
                .flatten()
                .map(AsRef::as_ref),
        )
    }
}

impl Source {
    pub fn cache_key(text: &str, format: crate::syntax::ecr::Format, target: &Target) -> u64 {
        let mut key = DefaultHasher::new();
        text.hash(&mut key);
        format.hash(&mut key);
        // Selection offsets are only valid under the same compiler settings.
        if text.contains("{%") {
            target.hash(&mut key);
        }
        key.finish()
    }

    pub fn restore(&mut self, text: &str, target: &Target) {
        text.clone_into(&mut self.text);
        if let Some(selection) = &mut self.selection {
            selection.target.clone_from(target);
        }
    }

    fn keys(&self) -> Vec<u32> {
        let mut keys = if self.selection.is_some() {
            // Guard bodies can be raw template text. Include both "ready"
            // and "ready?" just as the raw scan in references does.
            let mut keys = Vec::new();
            for part in self.text.split_inclusive(|c| !word(c)) {
                let stem = part.trim_end_matches(|c| !word(c));
                if !stem.is_empty() {
                    keys.push(hash(stem));
                    if part.ends_with(['?', '!']) {
                        keys.push(hash(part));
                    }
                }
            }
            keys.sort_unstable();
            keys
        } else {
            self.words.iter().map(|&(key, _)| key).collect()
        };
        keys.dedup();
        keys
    }

    // The spelling map spans every target. Narrow candidates using the
    // selected tokens only for ordinary references in this exact target.
    pub fn needs_view(&self, target: &Target, macro_sdk: bool) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|s| macro_sdk || s.target != *target)
    }

    pub fn document(&self, parser: &mut tree_sitter::Parser) -> Document {
        let hidden = self
            .selection
            .as_ref()
            .map_or(&[][..], |s| s.hidden.as_slice());
        Document::project_guards(parser, &self.text, 0, self.format, hidden)
    }

    pub fn collect(mut doc: Document, target: &Target) -> Self {
        let selection = doc.has_guards().then(|| {
            let hidden = if let Some(view) = View::select(target, &doc) {
                doc = view.doc;
                view.hidden
            } else {
                Vec::new()
            };
            Box::new(Selection {
                target: target.clone(),
                hidden,
            })
        });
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
                let scope = crate::index::lexical_owner(&doc, recv);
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
                        selection,
                        format: doc.format(),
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
        let doc = self.document(parser);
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
    fn projected_sources_record_only_active_tokens_and_keep_raw_utf16_columns() {
        let mut parser = crate::parser();
        let target = Target::default();
        let text = r#"class Example
  def unrelated
    "💎"; 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8
    "💎"; 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8
    "💎"; 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8
    "💎"; 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8
  end
  def show
    {% if flag?(:dev) %}unused{% else %}render{% end %}
  end
end"#;
        let source = Source::collect(Document::new(&mut parser, text.into(), 0), &target);
        assert!(source.candidates("unused").is_empty());
        let offsets = source.candidates("render");
        let at = text.find("render").unwrap();
        assert_eq!(offsets, [at]);
        assert!(source.needs_view(&target, true));
        assert!(!source.needs_view(&target, false));
        let projected = source.project(&mut parser, &offsets).unwrap();
        let full = source.document(&mut parser);
        for doc in [&projected, &full] {
            assert_eq!(doc.text, text);
            let token = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(at, at + 1)
                .unwrap();
            assert_eq!(doc.source(token), "render");
        }
    }

    #[test]
    fn range_parsing_keeps_the_candidate_and_resets_the_shared_parser() {
        let text = "class A\n private def other\n  \"💎\"\n  1 + 2 + 3 + 4 + 5 + 6 + 7 + 8\n end\n def show\n  render\n end\nend";
        let mut parser = crate::parser();
        let source = Source::collect(
            Document::new(&mut parser, text.into(), 0),
            &Target::default(),
        );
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
