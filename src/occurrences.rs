//! Closed workspace files retain compact candidate offsets, never trees.
//! A hash hit is only a prefilter. Check the spelling and resolve the actual
//! token in its current project before returning any locations.
use crate::document::Document;
use std::hash::{DefaultHasher, Hasher};

pub(crate) struct Source {
    pub text: String,
    words: Box<[(u32, u32)]>,
}

fn hash(name: &str) -> u32 {
    let mut h = DefaultHasher::new();
    h.write(name.as_bytes());
    h.finish() as u32
}

impl Source {
    pub fn collect(doc: Document) -> Self {
        let mut words = Vec::new();
        let mut cursor = doc.tree.walk();
        loop {
            let node = cursor.node();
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
                    return Self {
                        text: doc.text,
                        words: words.into_boxed_slice(),
                    };
                }
            }
        }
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
