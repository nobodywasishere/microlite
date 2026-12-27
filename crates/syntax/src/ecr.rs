//! ECR delimiters end at the first %>, even inside a Crystal string. Keep the
//! template's byte offsets so editor positions need no source map.
use std::ops::Range;

pub struct Tag {
    pub open: usize,
    pub body: Range<usize>,
    pub end: Option<usize>,
    pub output: bool,
    pub escaped: bool,
    pub trim_before: bool,
    pub trim_after: bool,
}

// The editor can still project an incomplete final tag. The generator needs
// the closing delimiter, including on comments and escaped tags.
pub fn tags(text: &str) -> impl Iterator<Item = Tag> + '_ {
    let mut cursor = 0;
    std::iter::from_fn(move || {
        let open = cursor + text[cursor..].find("<%")?;
        let tail = &text[open + 2..];
        let trim_before = tail.starts_with('-');
        let tail = tail.strip_prefix('-').unwrap_or(tail);
        let escaped = tail.starts_with('%');
        let output = tail.starts_with('=');
        let tail = tail.strip_prefix(['=', '%']).unwrap_or(tail);
        let start = text.len() - tail.len();
        let (body, end) = match tail.split_once("%>") {
            Some((body, _)) => (body, Some(start + body.len() + 2)),
            None => (tail, None),
        };
        cursor = end.unwrap_or(text.len());
        let trim_after = end.is_some() && body.ends_with('-');
        Some(Tag {
            open,
            body: start..start + body.len() - usize::from(trim_after),
            end,
            output,
            escaped,
            trim_before: trim_before && !escaped,
            trim_after: trim_after && !escaped,
        })
    })
}

#[derive(Clone)]
pub struct Template {
    code: Box<[Range<usize>]>,
    format: Format,
}

/// How a source file embeds Crystal. A Jbuilder template is plain Crystal,
/// but it runs inside its caller and can use the caller's variables.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Format {
    #[default]
    Crystal,
    Ecr,
    Jbuilder,
}

impl Format {
    pub fn is_template(self) -> bool {
        self != Self::Crystal
    }
}

impl Template {
    pub fn new(text: &str) -> Self {
        let mut code = Vec::new();
        for tag in tags(text) {
            let mut span = tag.body;
            // Also tolerate the double-equals output spelling in editor buffers.
            if tag.output && text[span.clone()].starts_with('=') {
                span.start += 1;
            }
            if !tag.escaped && !text[span.clone()].starts_with('#') {
                code.push(span);
            }
        }
        Self {
            code: code.into_boxed_slice(),
            format: Format::Ecr,
        }
    }

    pub fn jbuilder(text: &str) -> Self {
        Self {
            code: std::iter::once(0..text.len()).collect(),
            format: Format::Jbuilder,
        }
    }

    pub fn format(&self) -> Format {
        self.format
    }

    /// The same kind of template after an edit.
    pub fn update(&self, text: &str) -> Self {
        match self.format {
            Format::Jbuilder => Self::jbuilder(text),
            _ => Self::new(text),
        }
    }

    pub fn end_at(&self, byte: usize) -> Option<usize> {
        // The cursor just before the closing delimiter is still in Crystal.
        let i = self.code.partition_point(|span| span.end < byte);
        let span = self.code.get(i)?;
        (span.start <= byte).then_some(span.end)
    }

    pub fn crystal(&self, text: &str) -> String {
        let mut bytes: Vec<_> = text
            .bytes()
            .map(|b| if matches!(b, b'\n' | b'\r') { b } else { b' ' })
            .collect();
        for span in &self.code {
            bytes[span.clone()].copy_from_slice(&text.as_bytes()[span.clone()]);
            if span.end < bytes.len() {
                // Control tags share a Crystal statement stream. A semicolon
                // between case/select and when is a syntax error. Output tags
                // are independent expressions, so keep incomplete calls from
                // consuming the next tag. A newline ends line comments in both.
                if text.as_bytes()[span.start - 1] == b'=' {
                    bytes[span.end] = b';';
                }
                bytes[span.end + 1] = b'\n';
            }
        }
        String::from_utf8(bytes).expect("ECR delimiters are ASCII")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bodies(text: &str) -> Vec<&str> {
        Template::new(text)
            .code
            .iter()
            .map(|span| &text[span.clone()])
            .collect()
    }

    #[test]
    fn controls_output_trim_markers_comments_and_escaped_delimiters() {
        let text = "x<% a %> <%- b -%> <%= c %><%-= d -%><%==e%> \
                    <%# not code %> <%%= escaped %> <%-% escaped -%><% f -%";
        assert_eq!(bodies(text), [" a ", " b ", " c ", " d ", "e", " f -%"]);
        assert!(bodies("<%% outer <%= nested %>").is_empty());
        assert!(bodies("<%# unfinished").is_empty());
        assert!(bodies("<%% unfinished").is_empty());
    }

    #[test]
    fn ecr_ends_at_the_first_closing_marker_including_inside_a_string() {
        assert_eq!(bodies("<% \"-%\" %>"), [" \"-%\" "]);
        assert_eq!(bodies("<% \"a%>b\" %><%= x %>"), [" \"a", " x "]);
    }

    #[test]
    fn control_flow_spans_tags_but_output_expressions_stay_separate() {
        let mut parser = crate::parser();
        for (text, kind) in [
            ("<% case x %><% when 1 %>a<% else %>b<% end %>", "case"),
            (
                "<% case x %><% in Int32 %>a<% in String %>b<% end %>",
                "case",
            ),
            ("<% select %><% when ch.receive %>x<% end %>", "select"),
        ] {
            let source = Template::new(text).crystal(text);
            let tree = parser.parse(&source, None).unwrap();
            let root = tree.root_node();
            assert!(!root.has_error(), "{}", root.to_sexp());
            assert_eq!(root.named_child(0).unwrap().kind(), kind);
        }
        let text = "<%-= user. -%><%= other %>";
        let tree = parser
            .parse(Template::new(text).crystal(text), None)
            .unwrap();
        assert!(tree.root_node().has_error());
        assert_eq!(tree.root_node().named_child_count(), 2);
    }

    #[test]
    fn cursor_includes_both_code_boundaries_and_unterminated_tags() {
        for text in [
            "<%|",
            "<%=|",
            "<%==|",
            "<%=|%>",
            "<%|x%>",
            "<%=x.|%>",
            "<%-= x.|-%>",
            "<% x.|",
        ] {
            let byte = text.find('|').unwrap();
            assert!(
                Template::new(&text.replace('|', "")).end_at(byte).is_some(),
                "{text}"
            );
        }
        for text in [
            "|<%=x%>", "<|%=x%>", "<%|=x%>", "<%=x%|>", "<%=x%>|", "<%x-|%>", "<%%|x%>",
            "<%# |x%>", "hello|",
        ] {
            let byte = text.find('|').unwrap();
            assert!(
                Template::new(&text.replace('|', "")).end_at(byte).is_none(),
                "{text}"
            );
        }
    }
}
