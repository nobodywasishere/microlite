//! Replay the same edits a client sends. A fresh parse is an oracle for stale
//! state only. Feature tests separately assert the meaning of each result.
use microlite::Server;
use serde_json::json;

const URI: &str = "file:///edit.cr";

fn open(source: &str) -> Server {
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"version":0,"text":source
        }}}),
    );
    server
}

fn compare(server: &mut Server, text: &str) {
    let mut fresh = open(text);
    let mut compare_at = |method: &str, line: usize, character: usize| {
        let msg = json!({"id":1,"method":format!("textDocument/{method}"),"params":{
            "textDocument":{"uri":URI}, "position":{"line":line,"character":character}
        }});
        let actual = server.request(msg.clone()).unwrap();
        assert!(actual.get("error").is_none(), "{msg}\n{actual}\n{text}");
        assert_eq!(Some(actual), fresh.request(msg.clone()), "{msg}\n{text}");
    };
    compare_at("documentSymbol", 0, 0);
    for (line, content) in text.split('\n').enumerate() {
        let mut col = 0;
        for c in content.trim_end_matches('\r').chars().chain(['\n']) {
            for method in ["definition", "hover", "completion"] {
                compare_at(method, line, col);
            }
            col += c.len_utf16();
        }
    }
}

#[test]
fn every_cursor_agrees_with_a_clean_open_after_typing_deleting_and_undoing() {
    let mut server = open("");
    let mut version = 0;
    for fragment in [
        "self.name",
        "self.nam",
        "self.",
        "self",
        "self.\n      name",
        "self.each do\n      value = 1\n    end",
        "self.\n      value = 1\n    end",
        "call(self.name)",
        "call(self.",
        "items[self.",
        "self.\n      end_here",
        "(self).",
        "self.name(",
        "self.name(\"",
        "self.name(\"💡\")",
        "self.name(\"💎\")",
        "self.name(\"#{self.name}\")",
        "if ok\n      self.\n    end",
        "# self.",
        "",
        "self.",
        "self.name",
    ] {
        let text = format!(
            "class A\n  def name : String\n    \"hello\"\n  end\n  def test\n    {fragment}\n  end\n  def after\n    self.name\n  end\nend\n"
        );
        version += 1;
        let text = if version % 3 == 0 {
            text.replace('\n', "\r\n")
        } else {
            text
        };
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":URI,"version":version},
            "contentChanges":[{"text":text}]
        }}));
        compare(&mut server, &text);
    }
}

#[test]
fn incomplete_syntax_does_not_poison_neighbors_or_disappear_from_the_outline() {
    for newline in ["\r\n", "\n"] {
        let text = "class A\n  def foo\n    1\n  end\n  def bar\n    self.\n  end\n  def baz\n    self.foo\n  end\nend\n".replace('\n',newline);
        let mut server = open(&text);
        let mut at = |method: &str, line: usize, col: usize| {
            server
                .request(
                    json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                        "textDocument":{"uri":URI},"position":{"line":line,"character":col}
                    }}),
                )
                .unwrap()["result"]
                .take()
        };
        let symbols = at("documentSymbol", 0, 0);
        assert_eq!(symbols[0]["name"], "A");
        assert_eq!(
            symbols[0]["children"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["foo", "bar", "baz"]
        );
        assert!(
            at("completion", 5, 9)
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["label"] == "foo")
        );
        assert_eq!(at("definition", 8, 10)[0]["range"]["start"]["line"], 1);
        assert_eq!(at("hover", 8, 10)["contents"]["value"], "def foo : Int32");
    }
}

#[test]
fn cached_queries_match_a_fresh_session_across_body_signature_and_macro_edits() {
    let mut server = open("");
    let original = "def value : Int32; 1; end";
    for (version, declaration) in [
        original,
        "def value : Int32; 2; end",
        "def value : String; \"s\"; end",
        "{% if true %}def value : Bool; true; end{% end %}",
        "{% if false %}def value : Bool; true; end{% end %}",
        original,
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{declaration}\ndef read; value; end\nvalue\n");
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":URI,"version":version+1},
            "contentChanges":[{"text":text}]
        }}));
        let mut fresh = open(&text);
        for method in ["hover", "definition", "references", "diagnostic"] {
            let msg = json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":URI},"position":{"line":2,"character":1},
                "context":{"includeDeclaration":true}
            }});
            let expected = fresh.request(msg.clone()).unwrap();
            assert!(expected.get("error").is_none(), "{expected}");
            assert_eq!(server.request(msg).unwrap(), expected, "{method} at {text}");
        }
    }
}
