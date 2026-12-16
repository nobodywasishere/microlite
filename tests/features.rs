//! Expectations use the editor's coordinates. ¦ is the cursor and «…» is the
//! exact destination of a definition request, including operator punctuation.
use serde_json::{Value, json};
use uvite::Server;

const URI: &str = "file:///project/main.cr";

fn position(text: &str) -> Value {
    json!({"line":text.bytes().filter(|&b| b == b'\n').count(),
           "character":text.rsplit('\n').next().unwrap().encode_utf16().count()})
}

struct Answer {
    definition: Value,
    hover: Value,
    items: Vec<Value>,
    source: String,
}

fn query(source: &str) -> Answer {
    let source = source.replace(['«', '»'], "");
    let (left, right) = source.split_once('¦').expect("cursor");
    assert!(!right.contains('¦'));
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"version":1,"text":format!("{left}{right}")
        }}}),
    );
    let mut ask = |method: &str| {
        let mut response = server
            .request(json!({"method":format!("textDocument/{method}"),"id":1,
            "params":{"textDocument":{"uri":URI},"position":position(left)}}))
            .unwrap();
        assert!(response.get("error").is_none(), "{source}\n{response}");
        response["result"].take()
    };
    Answer {
        definition: ask("definition"),
        hover: ask("hover"),
        items: ask("completion").as_array().unwrap().clone(),
        source,
    }
}

impl Answer {
    fn labels(&self) -> Vec<&str> {
        self.items
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect()
    }

    fn unresolved(&self) {
        assert_eq!(self.definition, json!([]), "{}", self.source);
        assert_eq!(self.hover, Value::Null, "{}", self.source);
    }

    fn completion(&self, label: &str) -> &Value {
        let mut found = self.items.iter().filter(|i| i["label"] == label);
        let item = found
            .next()
            .unwrap_or_else(|| panic!("missing {label} in {:?}\n{}", self.labels(), self.source));
        assert!(
            found.next().is_none(),
            "duplicate {label} in {}",
            self.source
        );
        item
    }
}

fn resolves(source: &str, hover: &str) {
    let answer = query(source);
    let clean = source.replace('¦', "");
    let (before, marked) = clean.split_once('«').unwrap();
    let (name, _) = marked.split_once('»').unwrap();
    let range = json!({"start":position(before), "end":position(&format!("{before}{name}"))});
    assert_eq!(
        answer.definition,
        json!([{"uri":URI,"range":range}]),
        "{source}"
    );
    assert_eq!(answer.hover["contents"]["value"], hover, "{source}");
}

#[test]
fn text_does_not_resolve_to_code() {
    for fragment in [
        "\"he¦llo\"",
        "'h¦'",
        ":he¦llo",
        ":\"he¦llo\"",
        "/he¦llo/",
        "%w(he¦llo hi)",
        "# he¦llo",
        "print \"he¦llo",
        "x = <<-TXT\nhe¦llo\nTXT",
    ] {
        let answer = query(&format!("def hello\nend\ndef h\nend\n{fragment}"));
        answer.unresolved();
        assert!(
            answer.items.is_empty(),
            "unexpected completions in {fragment}: {:?}",
            answer.labels()
        );
    }
}

#[test]
fn interpolation_and_actual_calls_are_code() {
    for expr in [
        "he¦llo",
        "he¦llo()",
        "\"#{he¦llo}\"",
        "a = \"a#{he¦llo()}b\"",
        "puts(he¦llo)",
    ] {
        resolves(
            &format!("def «hello» : String\n  \"hi\"\nend\n{expr}"),
            "def hello : String",
        );
    }
}

#[test]
fn named_keys_never_jump_to_a_method_or_local_of_the_same_name() {
    for expr in ["foo(he¦llo: hello)", "{he¦llo: hello}"] {
        query(&format!("def hello\nend\nhello = 1\n{expr}")).unresolved();
    }
}

#[test]
fn completion_replaces_the_whole_name_at_every_cursor_boundary() {
    for (name, suffix, kind) in [("ready?", "()", 2), ("save!", "", 2), ("café", "", 2)] {
        for split in 0..=name.chars().count() {
            let prefix: String = name.chars().take(split).collect();
            let tail = &name[prefix.len()..];
            let before = format!("class User\r\n  def {name}\r\n  end\r\nend\r\n\"🚀\"; User.new.");
            let answer = query(&format!("{before}{prefix}¦{tail}{suffix}"));
            let item = answer.completion(name);
            assert_eq!(item["kind"], kind);
            assert_eq!(
                item["textEdit"],
                json!({"newText":name, "range":{
                    "start":position(&before), "end":position(&format!("{before}{name}"))
                }}),
                "{}",
                answer.source
            );
        }
    }
}

#[test]
fn field_completion_includes_the_sigil_once() {
    let answer = query("class Foo\n  @name : String\n  def name\n    @na¦me\n  end\nend");
    let item = answer.completion("@name");
    assert_eq!(item["kind"], 5);
    assert_eq!(
        item["textEdit"],
        json!({"newText":"@name","range":{"start":{"line":3,"character":4},"end":{"line":3,"character":9}}})
    );
}

#[test]
fn completion_does_not_consume_surrounding_syntax() {
    let answer = query("def ready?\nend\nif !rea¦dy? && true\nend");
    let item = answer.completion("ready?");
    assert_eq!(
        item["textEdit"]["range"],
        json!({"start":{"line":2,"character":4},"end":{"line":2,"character":10}})
    );
}

#[test]
fn identifier_ranges_are_utf16_and_preserve_crlf() {
    for token in ["¦hello", "h¦ello", "hell¦o", "hello¦"] {
        let answer = query(&format!("\"🚀\"; hello = \"hi\"\r\n\"🤔\"; {token}\r\n"));
        assert_eq!(answer.hover["contents"]["value"], "hello : String");
        assert_eq!(
            answer.hover["range"],
            json!({"start":{"line":1,"character":6},"end":{"line":1,"character":11}})
        );
        assert_eq!(
            answer.definition,
            json!([{"uri":URI,"range":{"start":{"line":0,"character":6},"end":{"line":0,"character":11}}}])
        );
    }
}
