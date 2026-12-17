//! Folding and structural selection over live .cr and .ecr buffers.
use microlite::{DocumentExt, Server, document::Document};
use serde_json::{Value, json};

const CR: &str = "file:///example.cr";
const ECR: &str = "file:///view.ecr";

fn open(uri: &str, text: &str) -> Server {
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri, "text":text, "version":1}
    }}));
    server
}

fn folds(uri: &str, text: &str) -> Value {
    folding(&mut open(uri, text), uri)
}

fn folding(server: &mut Server, uri: &str) -> Value {
    let mut response = server
        .request(json!({"id":1,"method":"textDocument/foldingRange",
            "params":{"textDocument":{"uri":uri}}
        }))
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].take()
}

fn region(start: usize, end: usize) -> Value {
    json!({"startLine": start, "endLine":end})
}

#[test]
fn advertises_both_syntax_providers() {
    let mut server = Server::default();
    let init = server
        .request(json!({"id":1,"method":"initialize","params":{}}))
        .unwrap();
    let caps = &init["result"]["capabilities"];
    assert_eq!(caps["foldingRangeProvider"], true);
    assert_eq!(caps["selectionRangeProvider"], true);
}

#[test]
fn structural_folds_ignore_indentation_and_single_line_blocks() {
    let code = "class Shape
private def area
if ok
shapes.each do |shape|
puts shape.name
end
else
0
end
end
def count; 1; end
end
";
    for newline in ["\n", "\r\n", "\r"] {
        assert_eq!(
            folds(CR, &code.replace('\n', newline)),
            json!([
                region(0, 11),
                region(1, 9),
                region(2, 8),
                region(3, 5),
                region(6, 7)
            ])
        );
    }
}

#[test]
fn groups_only_adjacent_standalone_comments_and_imports() {
    let code = "# heading
# more
require \"foo\"
require \"bar\" # inline
require \"baz\"
# one

# new
# group
foo # trailing
# next
\"# hidden\"
\"require fake\"
foo do # block
  # first
  # second
  1
end";
    let comment = |start| json!({"startLine":start,"endLine":start+1,"kind":"comment"});
    assert_eq!(
        folds(CR, code),
        json!([
            comment(0), {"startLine":2,"endLine":4,"kind":"imports"},comment(7),
            region(13,17),comment(14)
        ])
    );
}

#[test]
fn nested_literals_arguments_and_macro_tags_preserve_boundaries() {
    let code = "foo(
  [
    1
  ] of Int32,
  {
    :hello => \"world\"
  }
)
macro make(name)
  {% if flag?(:unix) %}
    {{ name }}
  {% end %}
end
s = <<-TEXT
  # not
  # comments
  TEXT";
    assert_eq!(
        folds(CR, code),
        json!([
            region(0, 7),
            region(1, 3),
            region(4, 6),
            region(8, 12),
            region(9, 11),
            region(13, 16)
        ])
    );
}

#[test]
fn branches_stop_before_the_next_header() {
    let text = "def foo(x)
  case x
  when 1
    2
  when 2
    3
  end
rescue error
  nil
ensure
  cleanup
end";
    assert_eq!(
        folds(CR, text),
        json!([
            region(0, 11),
            region(1, 6),
            region(2, 3),
            region(4, 5),
            region(7, 8),
            region(9, 10)
        ])
    );
}

#[test]
fn skips_duplicate_start_lines_and_crossing_blocks() {
    assert_eq!(folds(CR, "foo([\n1\n])"), json!([region(0, 2)]));
    assert_eq!(
        folds(CR, "a.map do |x|\n x\nend.each do |x|\n x\nend"),
        json!([region(0, 2)])
    );
    assert_eq!(folds(CR, ""), json!([]));
}

fn selection(server: &mut Server, uri: &str, positions: Value) -> Value {
    server
        .request(json!({"id":1,"method":"textDocument/selectionRange",
            "params":{"textDocument":{"uri":uri},"positions":positions}
        }))
        .unwrap()
}

// Round-trip the actual LSP coordinates to the editor's source and require a
// strictly larger parent at every step. Exercise batched requests in order.
fn chains<'a>(
    server: &mut Server,
    uri: &str,
    text: &'a str,
    positions: &[(usize, usize)],
) -> Vec<Vec<&'a str>> {
    let doc = Document::new(&mut microlite::parser(), text.into(), 1);
    let points: Vec<_> = positions
        .iter()
        .map(|(l, c)| json!({"line":l,"character":c}))
        .collect();
    let response = selection(server, uri, json!(points));
    assert!(response.get("error").is_none(), "{response}");
    let results = response["result"].as_array().unwrap();
    assert_eq!(points.len(), results.len());
    points
        .iter()
        .zip(results)
        .map(|(pos, mut selection)| {
            let byte = doc.offset(pos).unwrap();
            let mut parts = vec![];
            let mut inner = byte..byte;
            loop {
                let range = &selection["range"];
                let span = doc.offset(&range["start"]).unwrap()..doc.offset(&range["end"]).unwrap();
                assert!(
                    span.start <= inner.start && span.end >= inner.end,
                    "{span:?} vs {inner:?}"
                );
                assert!(parts.is_empty() || span != inner, "{text}: {parts:?}");
                inner = span;
                parts.push(&text[inner.clone()]);
                let Some(parent) = selection.get("parent") else {
                    break;
                };
                selection = parent;
            }
            assert_eq!(parts.last(), Some(&text));
            parts
        })
        .collect()
}

#[test]
fn selection_expands_from_word_to_call_to_declaration_in_utf16() {
    let text = "class Tap\r\n  def render(message : String)\r\n    user.fetch(\"🎁\", message).strip\r\n  end\r\nend";
    let mut server = open(CR, text);
    let result = chains(&mut server, CR, text, &[(2, 22), (2, 14), (2, 4), (1, 24)]);
    assert_eq!(
        result[0],
        [
            "message",
            "(\"🎁\", message)",
            "user.fetch(\"🎁\", message)",
            "user.fetch(\"🎁\", message).strip",
            "def render(message : String)\r\n    user.fetch(\"🎁\", message).strip\r\n  end",
            text
        ]
    );
    assert_eq!(result[1][0], "fetch");
    assert_eq!(result[2][0], "user");
    assert_eq!(&result[3][..2], ["String", "message : String"]);
}

#[test]
fn ecr_uses_real_lines_and_never_selects_projection_separators() {
    let text = "🌈<% if ok %><%= link.name %>\n<% else %>None\n<% end %>";
    let mut server = open(ECR, text);
    assert_eq!(folding(&mut server, ECR), json!([region(0, 2)]));
    let result = chains(&mut server, ECR, text, &[(0, 23), (1, 13)]);
    assert_eq!(
        result[0],
        [
            "name",
            "link.name",
            "if ok %><%= link.name %>\n<% else %>None\n<% end",
            text
        ]
    );
    assert_eq!(result[1], ["<% else %>None", text]);
    assert_eq!(folds(ECR, "<% if x %> <%= y %> <% end %>"), json!([]));
}

#[test]
fn unsaved_edits_replace_old_ranges_even_during_recovery() {
    let mut server = open(CR, "def f; end");
    assert_eq!(folding(&mut server, CR), json!([]));
    for (version, text, expected) in [
        (2, "def f\n  if q.\n\n  foo = 1\nend", json!([region(0, 4)])),
        (
            3,
            "def f\n  if q.ok?\n    foo = 1\n  end\nend",
            json!([region(0, 4), region(1, 3)]),
        ),
        (4, "def f\n  if q.\n", json!([])),
    ] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":CR,"version":version}, "contentChanges":[{"text":text}]
        }}));
        assert_eq!(folding(&mut server, CR), expected, "{text}");
        assert_eq!(chains(&mut server, CR, text, &[(1, 6)])[0][0], "q");
    }
}

#[test]
fn selection_handles_end_of_file_and_empty_buffers() {
    for (text, pos, first) in [
        ("", (0, 0), ""),
        ("  \n  ", (1, 2), "  "),
        ("x = value", (0, 9), "value"),
    ] {
        let result = chains(&mut open(CR, text), CR, text, &[pos]);
        assert_eq!(result[0][0], first);
    }
}

#[test]
fn invalid_or_split_surrogate_positions_fail_the_batch() {
    let mut server = open(CR, "\"🌈\"");
    for bad in [
        Value::Null,
        json!({}),
        json!([{"line":0,"character":0},{"line":0,"character":2}]),
        json!([{"line":1,"character":0}]),
        json!([{"line":0,"character":5}]),
    ] {
        assert_eq!(selection(&mut server, CR, bad)["error"]["code"], -32602);
    }
    assert_eq!(selection(&mut server, CR, json!([]))["result"], json!([]));
}

#[test]
fn selection_preserves_nesting_when_macro_content_includes_trailing_whitespace() {
    let text = "macro make(name)\n  {% if true %}\n    def {{ name.id }}\n      1\n    end\n  {% end %}\nend";
    let result = chains(&mut open(CR, text), CR, text, &[(3, 6), (2, 13)]);
    assert!(
        result[0]
            .iter()
            .any(|part| part.starts_with("{% if true %}"))
    );
    assert_eq!(result[1][0], "name");
}

#[test]
fn ecr_selection_expands_through_interpolation_to_the_string() {
    let text = r#"<%= "Hello #{user.name}" %>"#;
    let result = chains(&mut open(ECR, text), ECR, text, &[(0, 20)]);
    assert_eq!(
        result[0],
        [
            "name",
            "user.name",
            "#{user.name}",
            r#""Hello #{user.name}""#,
            text
        ]
    );
}
