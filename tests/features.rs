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

const NAMES: &str = "module Models\n  class User\n  end\n  struct View\n  end\n  VERSION = 1\n  module More\n    class Extra\n    end\n  end\nend\nmodule Tools\n  class Other\n  end\nend\nclass Models::Order\nend\n";

#[test]
fn namespace_completion_only_shows_immediate_children_and_inserts_the_leaf() {
    for (expr, expected) in [
        (
            "Models::¦",
            vec!["More", "Order", "User", "VERSION", "View"],
        ),
        ("Models::U¦ser", vec!["User"]),
        ("Models::More::¦", vec!["Extra"]),
        (
            "::Models::¦",
            vec!["More", "Order", "User", "VERSION", "View"],
        ),
        ("Missing::¦", vec![]),
        ("::¦", vec!["Models", "Tools"]),
        ("¦", vec!["Models", "Tools"]),
    ] {
        let answer = query(&format!("{NAMES}{expr}"));
        let mut labels = answer.labels();
        labels.sort();
        assert_eq!(labels, expected, "{expr}");
        for item in answer.items {
            assert_eq!(item["label"], item["textEdit"]["newText"]);
            assert!(!item["label"].as_str().unwrap().contains("::"));
        }
    }
}

#[test]
fn definition_and_hover_follow_the_selected_qualification_segment() {
    for (expr, target, signature) in [
        ("Mo¦dels::More::Extra", "Models", "module Models"),
        ("Models::Mo¦re::Extra", "More", "module More"),
        ("Models::More::E¦xtra", "Extra", "class Extra"),
        ("::Models::Us¦er.new", "User", "class User"),
        ("Models::V¦ERSION", "VERSION", "VERSION = 1"),
    ] {
        let marked = NAMES.replacen(target, &format!("«{target}»"), 1);
        let source = format!("{marked}{expr}");
        resolves(&source, signature);
        let result = query(&source);
        let line = expr.replace('¦', "");
        let start = line.find(target).unwrap();
        assert_eq!(
            result.hover["range"],
            json!({"start":position(&format!("{NAMES}{}",&line[..start])),
            "end":position(&format!("{NAMES}{}",&line[..start+target.len()]))})
        );
    }
}

#[test]
fn nested_types_win_locally_and_explicit_global_paths_bypass_shadowing() {
    resolves(
        "class User\nend\nmodule A\n  class «User»\n  end\n  def get(x : Us¦er)\n  end\nend",
        "class User",
    );
    resolves(
        "class «User»\nend\nmodule A\n  class User\n  end\n  def get(x : ::Us¦er)\n  end\nend",
        "class User",
    );
    resolves("enum Mode\n  «Off»\n  On\nend\nMode::O¦ff", "Off");
    resolves(
        "alias «Person» = String\nx : Pe¦rson",
        "alias Person = String",
    );
}

#[test]
fn class_and_instance_members_never_leak_into_each_other() {
    let body = "class User\n  def self.find : User\n    new\n  end\n  def name\n  end\n  private def secret\n  end\n  private def self.key\n  end\n  def check\n    HERE\n  end\nend\n";
    for (expr, yes, no) in [
        ("User.¦", "find", vec!["secret", "key", "name", "check"]),
        ("User.new.¦", "name", vec!["secret", "find", "key"]),
        ("User.find.¦", "check", vec!["key", "find", "secret"]),
        ("(User.find).¦", "name", vec!["key", "find", "secret"]),
    ] {
        let answer = query(&format!("{}{expr}", body.replace("HERE", "42")));
        answer.completion(yes);
        for name in no {
            assert!(!answer.labels().contains(&name), "{expr} includes {name}");
        }
    }
    query(&body.replace("HERE", "sec¦")).completion("secret");
    query(&format!("{}User.new.se¦cret", body.replace("HERE", "42"))).unresolved();
}
