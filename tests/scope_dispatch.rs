use microlite::Server;
use serde_json::{Value, json};

fn ask(library: &str, source: &str, method: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///library.cr","text":library
    }}));
    let uri = "file:///main.cr";
    let (left, right) = source.split_once('¦').unwrap();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("require \"./library\"\n{left}{right}")}
    }}));
    let result = server.request(json!({"method":format!("textDocument/{method}"),"id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":1+left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

fn lines(result: Value) -> Vec<u64> {
    let mut rows: Vec<_> = result
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    rows.sort();
    rows
}

#[test]
fn implicit_calls_fall_back_to_matching_top_level_signatures() {
    let lib = "private def emit(a, b); end\ndef emit(a : Bool); end\n";
    for (call, uri, line) in [
        ("em¦it 1, 2", "file:///main.cr", 1),
        ("em¦it(1, name: 2)", "file:///main.cr", 2),
        ("em¦it(1) { 2 }", "file:///main.cr", 3),
        ("em¦it(1)", "file:///main.cr", 5),
        ("em¦it(true)", "file:///library.cr", 1),
        ("em¦it(1, 2, 3)", "file:///main.cr", 6),
        ("::em¦it(1, 2)", "file:///main.cr", 1),
    ] {
        let source = format!(
            r#"private def emit(first, second); :a; end
private def emit(first, *, name); :b; end
private def emit(first, &); :c; end
class Local
  def emit(value : Int32); 1; end
  def emit(a, b, c); 2; end
  def run
    {call}
  end
end"#
        );
        let targets = ask(lib, &source, "definition");
        assert_eq!(lines(targets.clone()), [line], "{call}: {targets}");
        assert_eq!(targets[0]["uri"], uri, "{call}");
        assert_eq!(
            ask(lib, &source, "diagnostic")["items"],
            json!([]),
            "{call}"
        );
    }
}

#[test]
fn private_helpers_are_local_and_take_precedence_only_when_applicable() {
    let lib = "private def helper(arg); 1; end\ndef helper(arg : Bool); true; end\n";
    let foreign = "he¦lper(true)";
    let targets = ask(lib, foreign, "definition");
    assert_eq!(lines(targets.clone()), [1], "{targets}");
    let hidden = ask("private def hidden; end", "hi¦dden", "definition");
    assert_eq!(hidden, json!([]));
    for (expr, uri, line) in [
        ("hel¦per(true)", "file:///library.cr", 1),
        ("hel¦per(1)", "file:///main.cr", 2),
    ] {
        let code = format!("\nprivate def helper(arg : Int32); 1; end\n{expr}");
        let targets = ask(lib, &code, "definition");
        assert_eq!(lines(targets.clone()), [line], "{targets}");
        assert_eq!(targets[0]["uri"], uri);
    }
}

#[test]
fn a_concrete_self_dispatch_never_redirects_to_the_top_level() {
    let code = "private def pick(a, b); 1; end\nclass Service\n  def pick(a); 0; end\n  def run; self.pi¦ck(1, 2); end\nend";
    let targets = ask("", code, "definition");
    assert_eq!(lines(targets), [3]);
}

#[test]
fn a_closed_body_resolves_private_helpers_in_its_defining_file() {
    let lib = "class Client\n  def build(x); end\n  def wrap(x); build(x, 1); end\nend\nprivate def build(x, n) : Bool; true; end";
    let code = "private def build(x, n) : String; end\nresult = Client.new.wrap(1)\nres¦ult";
    assert_eq!(
        ask(lib, code, "hover")["contents"]["value"],
        "result : Bool"
    );
}

#[test]
fn fallback_obeys_inherited_defaults_labels_splats_and_class_methods() {
    let lib = r#"def render(value); true; end
class Parent
  def render(value, radix = 10); 0; end
end
class Child < Parent
  def render(a, b, c); 2; end
  def self.render(a, b); :class; end
end"#;
    for (method, expected) in [("run", 2), ("self.run", 0)] {
        let code = format!("class Child\n  def {method}; ren¦der(1); end\nend");
        assert_eq!(lines(ask(lib, &code, "definition")), [expected]);
    }
    let lib = "def emit(value); true; end\n";
    for decl in ["*args", "value", "value : Int32"] {
        let code =
            format!("class Child\n  def emit({decl}); 1; end\n  def run; em¦it(1); end\nend");
        assert_eq!(lines(ask(lib, &code, "definition")), [2]);
    }
}

#[test]
fn a_matching_private_helper_wins_over_a_public_method_in_any_file() {
    let lib = "def helper(value : Int32); true; end\nprivate def hidden; end";
    let code = "private def helper(value); 1; end\nresult = helper(1)\nres¦ult";
    assert_eq!(
        ask(lib, code, "hover")["contents"]["value"],
        "result : Int32"
    );
    let items = ask(lib, "hi¦", "completion");
    assert!(
        !items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "hidden")
    );
}
