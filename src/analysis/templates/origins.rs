//! Consume Crystal's location pragmas as syntax tokens. A filename is only
//! evidence of origin, never permission to read a file or run the generator.
use crate::document::Document;
use std::collections::BTreeSet;

pub(crate) fn templates(doc: &Document) -> Vec<String> {
    if !doc.text.contains("#<loc:push>") {
        return vec![];
    }
    // A generator can write Crystal with the original template suffix.
    // The ECR projection erased its tokens. Do not reinterpret live tags.
    let raw;
    let doc = if doc.template.is_some() {
        raw = Document::new(&mut crate::parser(), doc.text.clone(), doc.version);
        let root = raw.tree.root_node();
        if doc.text.match_indices("<%").any(|(at, _)| {
            !root
                .named_descendant_for_byte_range(at, at + 2)
                .is_some_and(crate::analysis::in_text)
        }) {
            return vec![];
        }
        &raw
    } else {
        doc
    };

    // The first real token after a location proves that this frame contributed
    // code. Nested frames have independent locations. Only commit the group
    // when its outermost frame is balanced.
    let mut frames = Vec::new();
    let mut paths = Vec::new();
    let mut committed = 0;
    let mut cursor = doc.tree.walk();
    'tokens: loop {
        if cursor.goto_first_child() {
            continue;
        }
        let token = cursor.node();
        match token.kind() {
            "loc_pragma_push" => frames.push(None),
            "loc_pragma_pop" => {
                if frames.pop().is_some() && frames.is_empty() {
                    committed = paths.len();
                }
            }
            "loc_pragma_location" => {
                if let Some(frame) = frames.last_mut() {
                    *frame = Some(doc.source(token));
                }
            }
            // ECR emits a control comment as "# note #<loc:pop>". Its
            // terminator is part of the comment. Discard this empty frame
            // so it cannot hide later, independently balanced expressions.
            "comment"
                if doc.source(token).trim_end().ends_with("#<loc:pop>")
                    && token.prev_sibling().is_some_and(|location| {
                        location.kind() == "loc_pragma_location"
                            && location.start_position().row == token.start_position().row
                            && doc.text[..location.start_byte()].ends_with("#<loc:push>")
                    }) =>
            {
                frames.pop();
            }
            // An empty output tag is wrapped in parentheses by ECR.
            ")" | ";" => {}
            _ if !token.is_extra() && !token.is_missing() && !token.is_error() => {
                if let Some(path) = frames.last_mut().and_then(Option::take) {
                    paths.push(path);
                }
            }
            _ => {}
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'tokens;
            }
        }
    }

    let mut seen = BTreeSet::new();
    paths[..committed]
        .iter()
        .filter_map(|marker| filename(marker))
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

fn filename(marker: &str) -> Option<String> {
    let (prefix, column) = marker
        .strip_prefix("#<loc:")?
        .strip_suffix('>')?
        .rsplit_once(',')?;
    let (quoted, line) = prefix.rsplit_once(',')?;
    if line.parse::<i32>().ok()? <= 0 || column.parse::<i32>().ok()? <= 0 {
        return None;
    }
    let path: String = serde_json::from_str(quoted).ok()?;
    (!path.is_empty() && !path.contains("#{") && !path.contains(char::is_control)).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origins(source: &str) -> Vec<String> {
        templates(&Document::new(&mut crate::parser(), source.into(), 1))
    }

    #[test]
    fn controls_outputs_and_nested_frames_keep_their_own_origins() {
        let source = r#"#<loc:push>#<loc:"views/名前, 1.html",1,3> if user #<loc:pop>
#<loc:push>#<loc:"views/名前, 1.html",2,3>
#<loc:push>(#<loc:"C:\\views\\name.ecr",9,4> user.name )#<loc:pop>.to_s io
#<loc:"second",7,3> other
#<loc:pop>
#<loc:push>#<loc:"views/名前, 1.html",3,3> end #<loc:pop>"#;
        assert_eq!(
            origins(source),
            ["views/名前, 1.html", r"C:\views\name.ecr", "second"]
        );
    }

    #[test]
    fn a_child_does_not_prove_an_empty_parent_and_pop_restores_the_parent() {
        let nested = r#"#<loc:push>#<loc:"outer",1,1>
#<loc:push>#<loc:"inner",1,1> x #<loc:pop>
"#;
        assert_eq!(origins(&format!("{nested}#<loc:pop>")), ["inner"]);
        assert_eq!(
            origins(&format!("{nested}y #<loc:pop>")),
            ["inner", "outer"]
        );
    }

    #[test]
    fn lookalikes_in_markup_strings_comments_and_heredocs_do_not_count() {
        let source = r##"str << "#<loc:push>#<loc:\"fake\",1,1> call #<loc:pop>"
# See #<loc:push>#<loc:"fake",1,1> call #<loc:pop>
str << %q(#<loc:push>#<loc:"fake",1,1> call #<loc:pop>)
str << <<-EOS
#<loc:push>#<loc:"fake",1,1> call #<loc:pop>
EOS"##;
        assert!(origins(source).is_empty());
        for raw in [
            r#"<%= title %> #<loc:push>#<loc:"fake",1,1> x #<loc:pop>"#,
            r#"#<loc:push>#<loc:"fake",1,1> x #<loc:pop> <%= title %>"#,
        ] {
            let doc = Document::new_ecr(&mut crate::parser(), raw.into(), 1);
            assert!(templates(&doc).is_empty());
        }
    }

    #[test]
    fn reject_unscoped_empty_incomplete_and_malformed_locations() {
        for source in [
            r#"#<loc:"fake",1,1> x #<loc:pop>"#,
            r#"#<loc:push>#<loc:"fake",1,1> #<loc:pop>"#,
            r#"#<loc:push>(#<loc:"fake",1,1> )#<loc:pop>.to_s io"#,
            r#"#<loc:push>#<loc:"fake",1,1> x"#,
            r#"#<loc:push>#<loc:push>#<loc:"fake",1,1> x #<loc:pop>"#,
            r#"#<loc:push>#<loc:"fake",0,1> x #<loc:pop>"#,
            r#"#<loc:push>#<loc:"fake",1,> x #<loc:pop>"#,
            r#"#<loc:push>#<loc:"",1,1> x #<loc:pop>"#,
            r##"#<loc:push>#<loc:"#{name}",1,1> x #<loc:pop>"##,
        ] {
            assert!(origins(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn generated_crystal_with_a_template_extension_and_comment_controls() {
        let source = r#"io << "<% escaped %>"
#<loc:push>#<loc:"ignored",1,3> # <% skip %> #<loc:pop>
#<loc:push>(#<loc:"actual",2,4> user )#<loc:pop>.to_s io
#<loc:push>#<loc:"incomplete",3,3> x"#;
        let doc = Document::new_ecr(&mut crate::parser(), source.into(), 1);
        assert_eq!(templates(&doc), ["actual"]);
    }
}
