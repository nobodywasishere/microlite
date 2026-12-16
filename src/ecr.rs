//! ECR delimiters end at the first %>, even inside a Crystal string. Keep the
//! template's byte offsets so editor positions need no source map.
use std::ops::Range;

pub(crate) struct Template {
    code: Box<[Range<usize>]>,
}

impl Template {
    pub fn new(text: &str) -> Self {
        let mut code = Vec::new();
        let mut cursor = 0;
        while let Some(open) = text[cursor..].find("<%") {
            let tail = &text[cursor + open + 2..];
            let tail = tail.strip_prefix('-').unwrap_or(tail);
            let escaped = tail.starts_with('%');
            // Also tolerate the double-equals output spelling in editor buffers.
            let tail = tail
                .strip_prefix("==")
                .or_else(|| tail.strip_prefix(['=', '%']))
                .unwrap_or(tail);
            let start = text.len() - tail.len();
            let body = match tail.split_once("%>") {
                Some((body, _)) => {
                    cursor = start + body.len() + 2;
                    body.strip_suffix('-').unwrap_or(body)
                }
                None => {
                    cursor = text.len();
                    tail
                }
            };
            if !escaped && !body.starts_with('#') {
                code.push(start..start + body.len());
            }
        }
        Self {
            code: code.into_boxed_slice(),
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
