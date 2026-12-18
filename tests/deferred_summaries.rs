//! Request return evidence from another file, after its syntax tree has gone.
//! The client method itself is never called.
use microlite::Server;
use serde_json::json;

const MAIN: &str = "file:///app/main.cr";
const LIB: &str = "file:///app/lib.cr";

fn open(s: &mut Server, uri: &str, text: &str) {
    s.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":text}
    }}));
}

fn expect(s: &mut Server, line: usize, name: &str, ty: &str) {
    let reply = s.request(json!({"id":1,"method":"textDocument/hover","params":{
        "textDocument":{"uri":MAIN},"position":{"line":line,"character":2},"compactUnknowns":true
    }})).unwrap();
    assert_eq!(
        reply["result"]["contents"]["value"],
        format!("{name} : {ty}"),
        "{reply}"
    );
}

// Exceed the inexpensive index walk while staying within the ordinary method walk.
fn padding() -> String {
    "  1\n".repeat(72)
}

#[test]
fn sdk_returns_keep_their_owner_and_symbolic_block_result() {
    let mut s = Server::default();
    let statements = padding();
    let sdk = format!(
        r#"module Clock
  class Zone
    def self.fixed
      new
    end
  end
  class Parser
    def offset
{statements}
      @zone = Zone.fixed
    end
  end
end
class String
  def pieces(empty : Bool, &block : String -> _)
    return if empty
{statements}
    yield "piece"
  end
end"#
    );
    s.request(json!({"method":"microlite/stdlib","params":{
        "rootUri":"file:///sdk","uri":"file:///sdk/prelude.cr","text":sdk
    }}));
    open(
        &mut s,
        MAIN,
        r#"def inspect_values(parser : Clock::Parser, text : String, empty : Bool)
  zone = parser.offset
  first = text.pieces(empty) { |part| part }
  second = text.pieces(empty) { |part| false }
end"#,
    );
    expect(&mut s, 1, "zone", "Clock::Zone");
    expect(&mut s, 2, "first", "String?");
    expect(&mut s, 3, "second", "Bool?");
}

#[test]
fn recovered_returns_follow_changes_to_closed_and_unsaved_sources() {
    let mut s = Server::default();
    let source = |value: &str| {
        format!(
            "def lookup(flag : Bool)\n{}  return {value} if flag\n  missing\nend",
            padding()
        )
    };
    let disk = source("1");
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":disk}}));
    open(
        &mut s,
        MAIN,
        "require \"./lib\"\ndef inspect_value(flag : Bool)\n  value = lookup(flag)\nend",
    );
    expect(&mut s, 2, "value", "~Int32");
    open(&mut s, LIB, &disk);
    for (version, value, ty) in [(2, ":ok", "~Symbol"), (3, "1", "~Int32")] {
        s.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":LIB,"version":version},"contentChanges":[{"text":source(value)}]
        }}));
        expect(&mut s, 2, "value", ty);
    }
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":LIB}}}));
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":source("false")}}));
    expect(&mut s, 2, "value", "~Bool");
}

#[test]
fn methods_generated_at_one_invocation_keep_independent_bodies() {
    let mut s = Server::default();
    let source = format!(
        r#"macro generate
  def self.first
{}
    1
  end
  def self.second
{}
    :ok
  end
end
class Pair
  generate
end"#,
        padding(),
        padding()
    );
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":source}}));
    open(
        &mut s,
        MAIN,
        "require \"./lib\"\ndef inspect_values\n  a = Pair.first\n  b = Pair.second\nend",
    );
    expect(&mut s, 3, "b", "Symbol");
    expect(&mut s, 2, "a", "Int32");
}

#[test]
fn switching_targets_updates_the_same_closed_declaration() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[
        {"uri":"file:///app","microlite":{"entrypoints":[
            {"name":"stable","path":"main.cr"},
            {"name":"preview","path":"main.cr","flags":["preview"]}
        ]}}
    ]}}));
    let source = format!(
        r#"def mode
{}
  selected
end
{{% if flag?(:preview) %}}
  def selected; 1; end
{{% else %}}
  def selected; false; end
{{% end %}}"#,
        padding()
    );
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":source}}));
    open(
        &mut s,
        MAIN,
        "require \"./lib\"\ndef inspect_mode\n  value = mode\nend",
    );
    expect(&mut s, 2, "value", "Bool");
    for (name, ty) in [("preview", "Int32"), ("stable", "Bool")] {
        s.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app","name":name}}));
        expect(&mut s, 2, "value", ty);
    }
}

#[test]
fn fallbacks_join_repeated_yields_with_their_distinct_siblings() {
    let mut s = Server::default();
    let lib = format!("def walk(&)\n{}  yield :done\nend", "  yield 1\n".repeat(9));
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":lib}}));
    open(
        &mut s,
        MAIN,
        "require \"./lib\"\ndef inspect_walk\n  walk do |item|\n  item\n  end\nend",
    );
    expect(&mut s, 3, "item", "Int32 | Symbol");
}

#[test]
fn loop_carried_returns_require_a_stable_type_across_all_writes() {
    for (initial, update, expected) in [
        ("0", "count += 1", "Int32?"),
        ("0_i64", "count -= 1_i64", "Int64?"),
        ("0", "count /= 2", "~Nil"),
        ("0", "count += 1.0", "~Nil"),
        ("0", "count = missing", "~Nil"),
        ("0", "consume(count = false)", "~Nil"),
        ("0", "head, *count = 1, false, true", "~Nil"),
        ("0", "count : Float64 = 1.2", "~Nil"),
        ("0", "populate(out count)", "~Nil"),
        ("0", r#"{{ ("co" + "unt = false").id }}"#, "~Nil"),
    ] {
        let mut s = Server::default();
        let lib = format!(
            "def scan(found : Bool)\n{}  count = {initial}\n  while found\n    return count if ready\n    {update}\n  end\n  nil\nend",
            padding()
        );
        s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":lib}}));
        open(
            &mut s,
            MAIN,
            "require \"./lib\"\ndef inspect_values(found : Bool)\n  result = scan(found)\nend",
        );
        expect(&mut s, 2, "result", expected);
    }
}
