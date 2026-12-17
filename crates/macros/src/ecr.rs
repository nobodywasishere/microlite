//! Pure implementation of the SDK's ecr/process generator. All inputs come
//! from the current macro invocation, including the name of the IO local.
use super::WORK_BYTES;
use crate::syntax::ecr::tags;
use std::fmt::Write;

pub(super) fn process_string(text: &str, filename: &str, buffer: &str) -> Option<String> {
    if text.len() > WORK_BYTES || filename.len() > WORK_BYTES || buffer.len() > WORK_BYTES {
        return None;
    }
    // Crystal's ECR lexer treats NUL as EOF.
    let text = text.split('\0').next()?;
    let name = inspect(filename);
    let mut out = String::new();
    let mut cursor = 0;
    let mut trim = false;
    let (mut position, mut line, mut column) = (0, 1, 1);
    for tag in tags(text) {
        let end = tag.end?;
        if cursor < tag.open {
            literal(
                &mut out,
                &text[cursor..tag.open],
                buffer,
                trim,
                tag.trim_before,
            );
            trim = false;
        }
        if tag.escaped {
            // Drop the escaping percent, preserving the original trim markers.
            let mut escaped = text[tag.open..end].to_owned();
            escaped.remove(tag.body.start - tag.open - 1);
            literal(&mut out, &escaped, buffer, trim, false);
        } else {
            // Source pragmas count Unicode characters in the original text,
            // including any whitespace omitted from the emitted literals.
            for c in text[position..tag.body.start].chars() {
                if c == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += 1;
                }
            }
            position = tag.body.start;
            let body = &text[tag.body];
            out.push_str("#<loc:push>");
            if tag.output {
                writeln!(
                    out,
                    "(#<loc:{name},{line},{column}>{body})#<loc:pop>.to_s {buffer}"
                )
                .ok()?;
            } else {
                let space = if body.starts_with(' ') { "" } else { " " };
                writeln!(out, "#<loc:{name},{line},{column}>{space}{body}#<loc:pop>").ok()?;
            }
        }
        if out.len() > WORK_BYTES {
            return None;
        }
        trim = tag.trim_after;
        cursor = end;
    }
    if cursor < text.len() {
        literal(&mut out, &text[cursor..], buffer, trim, false);
    }
    // The generator prints the result with puts, even for an empty template.
    if out.is_empty() {
        out.push('\n');
    }
    (out.len() <= WORK_BYTES).then_some(out)
}

fn literal(out: &mut String, mut value: &str, buffer: &str, trim_line: bool, trim_indent: bool) {
    if trim_line && let Some((_, tail)) = value.split_once('\n') {
        value = tail;
    }
    if trim_indent {
        let start = value.rfind('\n').map_or(0, |i| i + 1);
        if value[start..]
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t'..=b'\r'))
        {
            value = &value[..start];
        }
    }
    out.push_str(buffer);
    out.push_str(" << ");
    out.push_str(&inspect(value));
    out.push('\n');
}

// String#inspect escapes interpolation and non-printable characters, with
// uppercase hexadecimal digits and Crystal's dedicated control sequences.
fn inspect(s: &str) -> String {
    let mut out = String::from("\"");
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x1b' => out.push_str("\\e"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            '#' if chars.peek() == Some(&'{') => out.push_str("\\#"),
            c if printable(c) => out.push(c),
            c if c as u32 > 0xffff => write!(out, "\\u{{{:X}}}", c as u32).unwrap(),
            c => write!(out, "\\u{:04X}", c as u32).unwrap(),
        }
    }
    out.push('"');
    out
}

fn printable(c: char) -> bool {
    if c.is_ascii() {
        return !c.is_ascii_control();
    }
    // Rust and Crystal escape Unicode separators and other nonprinting
    // characters. Prefix a space so Rust leaves combining marks intact.
    c.escape_debug().next() == Some(c) || format!(" {c}").escape_debug().nth(1) == Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exact ecr/process output with the bundled SDK, including puts.
    #[test]
    fn uses_original_character_coordinates_across_multiline_tags() {
        assert_eq!(
            process_string("👋<%if user\r\n%><%= user.name %><% end %>", "a.ecr", "io").unwrap(),
            concat!(
                "io << \"👋\"\n",
                "#<loc:push>#<loc:\"a.ecr\",1,4> if user\r\n#<loc:pop>\n",
                "#<loc:push>(#<loc:\"a.ecr\",2,6> user.name )#<loc:pop>.to_s io\n",
                "#<loc:push>#<loc:\"a.ecr\",2,21> end #<loc:pop>\n",
            )
        );
    }

    #[test]
    fn escapes_interpolation_and_uses_crystal_string_literals_for_text_and_paths() {
        assert_eq!(
            process_string(
                "\"\\#{} #\x07\x0b\x1b\re\u{301}\u{200d}\u{a0}\u{8a}\n👹<%=foo%>",
                "\x1f\"#{}a.ecr",
                "buf"
            )
            .unwrap(),
            concat!(
                r#"buf << "\"\\\#{} #\a\v\e\ré\u200D\u00A0\u008A\n👹""#,
                "\n",
                r##"#<loc:push>(#<loc:"\u001F\"\#{}a.ecr",2,5>foo)#<loc:pop>.to_s buf"##,
                "\n",
            )
        );
    }

    #[test]
    fn trims_indentation_and_one_following_line_but_emits_empty_string_tokens() {
        let text = "hello\n\t<%- name -%>\n<%- x %> \r\n\t<%-= y -%>  body\n  tail";
        assert_eq!(
            process_string(text, "a.ecr", "buf").unwrap(),
            concat!(
                "buf << \"hello\\n\"\n",
                "#<loc:push>#<loc:\"a.ecr\",2,5> name #<loc:pop>\n",
                "buf << \"\"\n",
                "#<loc:push>#<loc:\"a.ecr\",3,4> x #<loc:pop>\n",
                "buf << \" \\r\\n\"\n",
                "#<loc:push>(#<loc:\"a.ecr\",4,6> y )#<loc:pop>.to_s buf\n",
                "buf << \"  tail\"\n",
            )
        );
        assert_eq!(
            process_string("text  <%- x -%>  text", "a.ecr", "io").unwrap(),
            "io << \"text  \"\n#<loc:push>#<loc:\"a.ecr\",1,10> x #<loc:pop>\nio << \"  text\"\n"
        );
    }

    #[test]
    fn escaped_delimiters_preserve_trim_markers_and_literal_contents() {
        assert_eq!(
            process_string(
                "<%%= x -%> / <%-%= y -%> <%% outer <%= inner %>",
                "a.ecr",
                "io"
            )
            .unwrap(),
            concat!(
                "io << \"<%= x -%>\"\n",
                "io << \" / \"\n",
                "io << \"<%-= y -%>\"\n",
                "io << \" \"\n",
                "io << \"<% outer <%= inner %>\"\n",
            )
        );
    }

    #[test]
    fn strict_output_preserves_comments_and_consumes_only_one_equals_sign() {
        assert_eq!(
            process_string("<%# hi %><%== value %>", "a.ecr", "io").unwrap(),
            concat!(
                "#<loc:push>#<loc:\"a.ecr\",1,3> # hi #<loc:pop>\n",
                "#<loc:push>(#<loc:\"a.ecr\",1,13>= value )#<loc:pop>.to_s io\n",
            )
        );
    }

    #[test]
    fn empty_templates_get_a_newline_and_incomplete_or_oversized_output_is_discarded() {
        assert_eq!(process_string("", "file", "io").unwrap(), "\n");
        assert_eq!(
            process_string("a\0<%", "file", "io").unwrap(),
            "io << \"a\"\n"
        );
        for tail in ["<%", "<%=x", "<%# note", "<%%=", "<%-= x -%", "<% a\0 %>"] {
            assert!(process_string(&format!("before {tail}"), "file", "io").is_none());
        }
        assert!(process_string(&"x".repeat(WORK_BYTES), "file", "io").is_none());
        assert!(
            process_string(&"<%=1%>".repeat(2000), "file", "io")
                .unwrap()
                .len()
                > 65536
        );
    }
}
