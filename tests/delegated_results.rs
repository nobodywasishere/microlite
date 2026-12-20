//! Calls whose result is supplied by a different overload or its fallback block.
use microlite::Server;
use serde_json::{Value, json};

fn query(lib: &str, source: &str, method: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///lib.cr", "text":lib
    }}));
    let uri = "file:///client.cr";
    let text = format!("require \"./lib\"\n{source}\n");
    let (before, after) = text.split_once('¦').unwrap();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("{before}{after}")}
    }}));
    let reply = server.request(json!({"id":1, "method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri},
        "position":{"line":before.matches('\n').count(), "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn hover(lib: &str, source: &str, expected: &str) {
    let result = query(lib, source, "hover");
    assert_eq!(result["contents"]["value"], expected, "{source}: {result}");
}

const MATH: &str = r#"struct Cursor(T)
  def read : T; end
  def +(count : Int)
    self + count.wide
  end
  def -(count : Int)
    self + (-count.wide)
  end
  def +(count : Int64) : self; end
  def -(other : self) : Int64; end
end
struct Int32
  def wide : Int64; end
end
struct Int64
  def - : Int64; end
end"#;

#[test]
fn operators_follow_the_overload_matching_the_converted_argument() {
    for operator in ["+", "-"] {
        let source =
            format!("def run(p : Cursor(String))\n count = 1\n (p {operator} count).re¦ad\nend");
        let hits = query(MATH, &source, "definition");
        assert_eq!(
            hits[0]["range"]["start"],
            json!({"line":1,"character":6}),
            "{source}: {hits}"
        );
        hover(
            MATH,
            &format!("def run(p : Cursor(String))\n result = (p {operator} 1).read\n r¦esult\nend"),
            "result : String",
        );
    }
    hover(
        MATH,
        "def run(p : Cursor(String))\n result = p - p\n r¦esult\nend",
        "result : Int64",
    );
    let changes_type = MATH.replace("Int64) : self", "Int64) : Cursor(Bool)");
    hover(
        &changes_type,
        "def run(p : Cursor(String))\n result = p + 1\n r¦esult\nend",
        "result : Cursor(Bool)",
    );
}

#[test]
fn operators_do_not_invent_missing_or_recursive_overloads() {
    let source = "def run(p : Cursor(String))\n (p + 1).re¦ad\nend";
    for lib in [
        MATH.replace("def wide : Int64", "def wide : Missing"),
        MATH.replace("def wide : Int64", "def wide : Int"),
        MATH.replace("def +(count : Int64) : self; end", ""),
        MATH.replace("self + count.wide", "self + count"),
    ] {
        assert_eq!(query(&lib, source, "definition"), json!([]), "{lib}");
    }
}

const LIST: &str = r#"struct Position(T)
  def value : T; end
  def visit(&)
    yield self
    self
  end
end
class List(T)
  @head : Position(T)
  def shift(&)
    if empty?
      yield
    else
      @head.visit { |p| remove(p) }
    end
  end
  def next?
    shift { nil }
  end
end"#;

#[test]
fn literal_fallbacks_flow_through_a_loop_guard_and_a_second_method() {
    let source = r#"class Inbox
  @items : List(String)
  def take
    while pos = @items.next?
      if retry_later
        notify(pos)
        next
      end
      break
    end
    pos
  end
  def receive
    if item = take
      item.va¦lue
    end
  end
end"#;
    let hits = query(LIST, source, "definition");
    assert_eq!(
        hits[0]["range"]["start"],
        json!({"line":1,"character":6}),
        "{hits}"
    );
    hover(
        LIST,
        "def run(items : List(String))\n result = items.next?\n r¦esult\nend",
        "result : Position(String)?",
    );
    hover(
        &LIST.replace("shift { nil }", "shift { false }"),
        "def run(items : List(String))\n result = items.next?\n r¦esult\nend",
        "result : Bool | Position(String)",
    );
}

#[test]
fn a_rechecked_condition_replaces_next_writes_but_preserves_break_values() {
    for kind in ["while", "until"] {
        let source = format!(
            r#"def test(ready : Bool)
  {kind} item = ready
    if retry_later
      item = 5
      next
    end
    item = "done"
    break
  end
  it¦em
end"#
        );
        hover("", &source, "item : Bool | String");
    }
}

#[test]
fn next_carries_a_write_when_the_guard_does_not_replace_it() {
    let source = r#"def test(ready : Bool)
  item = 1
  while ready
    item = "later"
    next
    item = false
  end
  it¦em
end"#;
    hover("", source, "item : Int32 | String");
    let closed = source
        .replace("it¦em", "item")
        .replace("while ready", "until ready");
    hover(
        &closed,
        "answer = test(false)\n ans¦wer",
        "answer : Int32 | String",
    );
}

#[test]
fn an_unknown_fallback_preserves_the_known_arm_with_or_without_parentheses() {
    let source = "def run(items : List(String))\n result = items.next?\n r¦esult\nend";
    for call in ["shift { unknown }", "shift() { unknown }"] {
        hover(
            &LIST.replace("shift { nil }", call),
            source,
            "result : ~Position(String)",
        );
    }
}

#[test]
fn ambiguous_or_unsupported_fallback_calls_do_not_produce_a_result() {
    let source = "def run(items : List(String))\n result = items.next?\n r¦esult\nend";
    for lib in [
        LIST.replace("def shift(&)", "def shift(arg, &)"),
        LIST.replace(
            "def shift(&)",
            "def shift(value = 1, &); 1; end\n  def shift(&)",
        ),
        LIST.replace("shift { nil }", "shift { break 1 }"),
    ] {
        let result = query(&lib, source, "hover");
        assert_eq!(result["contents"]["value"], "result : _", "{lib}: {result}");
    }
}
