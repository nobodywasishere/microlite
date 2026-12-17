use std::ops::Range;
use tree_sitter::Node;

pub struct Problem {
    pub span: Range<usize>,
    pub code: &'static str,
    pub message: String,
    pub fix: Option<Fix>,
}

pub struct Fix {
    pub title: String,
    pub span: Range<usize>,
    pub text: String,
}

impl Problem {
    pub fn new(span: Range<usize>, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            span,
            code,
            message: message.into(),
            fix: None,
        }
    }

    pub fn replace(mut self, span: Range<usize>, text: impl Into<String>, title: String) -> Self {
        self.fix = Some(Fix {
            title,
            span,
            text: text.into(),
        });
        self
    }

    pub fn within(&self, node: Node) -> bool {
        node.start_byte() <= self.span.start && self.span.end <= node.end_byte()
    }
}
