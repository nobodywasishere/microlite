use microlite::Server;
use serde_json::json;

const LIB: &str = r#"module Enumerable(T)
  def map_with_index(offset = 0, & : T, Int32 -> U) : Array(U) forall U; end
  def indexed(& : T -> U) : Array(U) forall U; end
  def changed(& : T -> U) : Array(U) forall U; end
  def different_container(& : T -> U) : Array(U) forall U; end
  def join(separator : String) : String; end
end
class Hash(K, V)
  def size : Int32; end
end
struct Tuple
  include Enumerable(Union(*T))
end
module Enumerable(T)
  def accumulate(output : X, & : T, X ->) : X forall X; end
  def accumulate(output) : Bool; end
  def pairs(& : T -> Tuple(K, V)) forall K, V
    accumulate({} of K => V) do |item, output|
      k, v = yield item
      output[k] = v
    end
  end
  def collect_keys(& : T -> Key) forall Key
    accumulate([] of Key) { |item, output| output << yield item }
  end
  def exits(& : T -> Key) forall Key
    accumulate([] of Key) { |item, output| break false }
  end
end
class Array(T)
  include Enumerable(T)
  def map_with_index(offset = 0, & : T, Int32 -> _)
    Array.new(size) { |i| yield @buffer[i], offset + i }
  end
  def indexed(& : T -> _)
    Array.new(size) { |i| yield @buffer[i] }
  end
  def changed(& : Int32 -> _)
    Array.new(size) { |i| yield i }
  end
  def different_container(& : T -> _)
    Other.new(size) { |i| yield @buffer[i] }
  end
  def map(& : T -> U) : Array(U) forall U; end
  def extract(& : T -> U) : U? forall U; end
  def keep(& : T -> U) : Array(T) forall U; end
  def sample(seed : U, & : T -> U) : U forall U; end
  def group(& : T -> U) : Hash(U, T) forall U; end
end
class Station::Sample
  getter reading : Float64
  def describe : String; end
  def describe(tone = 1) : String; end
  getter label : String?
  getter detail : Detail
  private def hidden : Int32; 1; end
  def needs(arg : String) : String; arg; end
end
class Station::Detail
  getter title : String
end
def identity(value : T) : T forall T; value; end
def wrap(value : Item) : Array(Item) forall Item; [value]; end
def choose(one : T, two : T) : T forall T; one; end
def pair(a : T, b : U) : Hash(T, U) forall T, U; end
def unrelated(x : T) : Text forall T; end
"#;

fn check(expression: &str, expected: Option<&str>) {
    let mut server = Server::default();
    server
        .request(json!({"method":"microlite/file","params":{"uri":"file:///model.cr","text":LIB}}));
    let uri = "file:///use.cr";
    let text = format!(
        "require \"./model\"\ndef show(samples : Array(Station::Sample))\n  data = {expression}\n  data\nend\n"
    );
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":text}
    }}));
    let reply = server
        .request(json!({"id":1,"method":"textDocument/hover","params":{
            "textDocument":{"uri":uri},"position":{"line":3 + expression.matches('\n').count(),"character":3}
        }}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(
        reply["result"]["contents"]["value"],
        format!("data : {}", expected.unwrap_or("_")),
        "{expression}\n{reply}"
    );
}

#[test]
fn forwarded_getters_instantiate_the_declared_result() {
    for (call, ty) in [
        ("samples.map(&.reading)", "Array(Float64)"),
        ("samples.map(&.describe)", "Array(String)"),
        ("samples.sample(1.5, &.reading)", "Float64"),
        ("samples.map &.reading", "Array(Float64)"),
        ("samples.map(&.detail.title)", "Array(String)"),
        ("samples.map(&.detail).map(&.title)", "Array(String)"),
        ("samples.map(&.label)", "Array(String?)"),
        ("samples.extract(&.label)", "String?"),
        ("samples.group(&.reading)", "Hash(Float64, Station::Sample)"),
        ("samples.keep(&.reading)", "Array(Station::Sample)"),
    ] {
        check(call, Some(ty));
    }
}

#[test]
fn direct_restrictions_bind_whole_type_names_and_require_agreement() {
    for (call, ty) in [
        ("identity(32)", "Int32"),
        ("identity(value: samples)", "Array(Station::Sample)"),
        ("wrap(Station::Sample.new)", "Array(Station::Sample)"),
        ("choose(1, 2)", "Int32"),
        ("pair(1, true)", "Hash(Int32, Bool)"),
        ("unrelated(1)", "Text"),
    ] {
        check(call, Some(ty));
    }
}

#[test]
fn missing_evidence_preserves_declared_shape_but_never_leaks_free_variables() {
    for call in [
        "samples.map(&.missing)",
        "samples.map(&.hidden)",
        "samples.map(&.needs)",
        "samples.map(&unknown)",
        "samples.map { |x| mystery(x) }",
        "wrap(unknown)",
    ] {
        check(call, Some("Array(_)"));
    }
    for call in [
        "samples.map(1, &.reading)",
        "samples.sample(false, &.reading)",
        "identity(unknown)",
        "choose(1, true)",
    ] {
        check(call, None);
    }
}

#[test]
fn explicit_blocks_bind_the_last_value_and_keep_nullable_outputs() {
    for (expr, ty) in [
        ("samples.map { |s| s.reading }", "Array(Float64)"),
        (
            "samples.map do |s|\n text = s.detail.title\n text\nend",
            "Array(String)",
        ),
        ("samples.map { |s| s.label }", "Array(String?)"),
        (
            "samples.map { |s| next 1 if stop; s.label }",
            "Array(Int32 | String | Nil)",
        ),
        (
            "samples.map do |s|\n s.reading\nrescue\n nil\nend",
            "Array(Float64?)",
        ),
        ("samples.map { |s| next 1; false }", "Array(Int32)"),
        ("samples.sample(1) { |s| unknown }", "~Int32"),
        (
            "samples.map { |s| break if stop; s.reading }",
            "Array(Float64)?",
        ),
        (
            "samples.map { |s| break :halt if stop; s.reading }",
            "Array(Float64) | Symbol",
        ),
        (
            "samples.map { |s| next unknown if stop; s.reading }",
            "Array(~Float64)",
        ),
        (
            "samples.map { |s| stop ? 1 : s.reading }",
            "Array(Float64 | Int32)",
        ),
        (
            "samples.extract { |s| stop ? 1 : s.reading }",
            "Float64 | Int32 | Nil",
        ),
        ("samples.map { |s| s }", "Array(Station::Sample)"),
        (
            "samples.group { |s| s.reading }",
            "Hash(Float64, Station::Sample)",
        ),
        ("samples.map { |s| [s.reading] }", "Array(Array(Float64))"),
        ("samples.map { |s| s.detail }.map(&.title)", "Array(String)"),
    ] {
        check(expr, Some(ty));
    }
    check("samples.sample(2) { |s| s.label }", None);
}

#[test]
fn an_untyped_yielding_override_can_use_a_matching_ancestor_contract() {
    check("samples.map_with_index { |s, i| i }", Some("Array(Int32)"));
    check(
        r##"samples.map_with_index { |s,i| "#{i},#{s.reading}" }.join(" ")"##,
        Some("String"),
    );
    check("samples.indexed { |s| s.reading }", Some("Array(Float64)"));
    check("samples.changed { |s| 1 }", None);
    check("samples.different_container { |s| 1 }", None);
    check("samples.indexed { |s| missing }", Some("Array(_)"));
}

#[test]
fn inherited_collection_result_selects_the_initializer_and_chained_method() {
    let mut server = Server::default();
    let lib = format!(
        "{LIB}\n{}",
        r#"class Item
  def at(other : String); self; end
  def at(other : Item); self; end
end
class Splat < Item; end
class Group < Item
  def initialize(name, members : Array, extra = nil); end
  def self.new(name, member : Item); new(name, [member]); end
end"#
    );
    server
        .request(json!({"method":"microlite/file","params":{"uri":"file:///model.cr","text":lib}}));
    let uri = "file:///use.cr";
    let src = r#"require "./model"
class Builder < Item
  def build(samples : Array(String))
    members = samples.map_with_index do |sample, i|
      member = Item.new
      member = Splat.new if i == 0
      member
    end
    Group.new("group", members).at(self)
  end
end"#;
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":src}
    }}));
    let line = src.lines().nth(8).unwrap();
    for (method, expected) in [("new", "def initialize"), ("at(", "def at(other : Item)")] {
        let reply = server.request(json!({"id":1,"method":"textDocument/definition","params":{
            "textDocument":{"uri":uri},"position":{"line":8,"character":line.find(method).unwrap()}
        }})).unwrap();
        let targets = reply["result"].as_array().unwrap();
        assert_eq!(targets.len(), 1, "{method}: {reply}");
        let target = &targets[0];
        assert_eq!(target["uri"], "file:///model.cr");
        assert_eq!(
            target["range"]["start"]["line"],
            lib.lines().position(|s| s.contains(expected)).unwrap(),
            "{method}: {reply}"
        );
    }
}

#[test]
fn a_nested_send_can_return_an_accumulator_typed_by_the_outer_block() {
    check(
        "samples.pairs { |s| {s, s.reading} }",
        Some("Hash(Station::Sample, Float64)"),
    );
    check(
        "samples.pairs { |s| {s.describe, s} }",
        Some("Hash(String, Station::Sample)"),
    );
    check(
        "samples.pairs { |s| {s, missing} }",
        Some("Hash(Station::Sample, _)"),
    );
    check("samples.pairs { |s| {s, s} }.size", Some("Int32"));
    check("samples.collect_keys(&.reading)", Some("Array(Float64)"));
    check("samples.exits(&.reading)", None);
    check(
        "{'x', 'y'}.pairs { |ch| {ch, \"ok\"} }",
        Some("Hash(Char, String)"),
    );
}
