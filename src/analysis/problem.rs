use std::ops::Range;
use tree_sitter::Node;

pub(crate) struct Problem {
    pub(crate) span: Range<usize>,
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) fix: Option<Fix>,
}

pub(crate) struct Fix {
    pub(crate) title: String,
    pub(crate) span: Range<usize>,
    pub(crate) text: String,
}

impl Problem {
    pub(crate) fn new(span: Range<usize>, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            span,
            code,
            message: message.into(),
            fix: None,
        }
    }

    pub(crate) fn replace(
        mut self,
        span: Range<usize>,
        text: impl Into<String>,
        title: String,
    ) -> Self {
        self.fix = Some(Fix {
            title,
            span,
            text: text.into(),
        });
        self
    }

    pub(crate) fn within(&self, node: Node) -> bool {
        node.start_byte() <= self.span.start && self.span.end <= node.end_byte()
    }
}
