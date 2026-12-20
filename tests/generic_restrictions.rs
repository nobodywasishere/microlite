use microlite::Server;
use serde_json::{Value, json};

fn ask(source: &str, feature: &str) -> Value {
    let uri = "file:///main.cr";
    let (left, right) = source.split_once('¦').unwrap();
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{left}{right}")
        }}}),
    );
    let response = server.request(json!({"method":format!("textDocument/{feature}"),"id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn proc_aliases_match_the_same_parameter_and_result_types() {
    let source = r#"alias Render = Int32 -> String
def render(fn : Render)
  fn.call(1)
end
def label(fn : Int32 -> String) : Symbol; :ok; end
"#;
    for (expr, ty) in [
        (r#"render(->(n : Int32) { "yes" })"#, "String"),
        (r#"label(->(n : Int32) { "yes" })"#, "Symbol"),
        (r#"render(->(n : String) { "no" })"#, "_"),
        ("render(->(n : Int32) { 1 })", "_"),
        (r#"label(-> { "no" })"#, "_"),
    ] {
        let result = ask(&format!("{source}v = {expr}\n¦v"), "hover");
        assert_eq!(result["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
}

#[test]
fn recursive_aliases_keep_their_name_inside_generic_arguments() {
    let source = r#"module Model
  alias Value = String | Array(Value)
  def self.elements : Array(Value); [] of Value; end
end
def visit(value : Model::Value) : Bool; true; end
def maybe(value : Model::Value?) : Bool; true; end
"#;
    for (expr, ty) in [
        ("[] of Model::Value", "Array(Model::Value)"),
        ("Model.elements", "Array(Model::Value)"),
        ("visit([] of Model::Value)", "Bool"),
        ("visit(Model.elements)", "Bool"),
        ("visit([1])", "_"),
        (r#"visit("text")"#, "Bool"),
        (r#"maybe("text")"#, "Bool"),
        ("maybe(nil)", "Bool"),
    ] {
        let result = ask(&format!("{source}v = {expr}\n¦v"), "hover");
        assert_eq!(result["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
}

#[test]
fn a_variadic_class_binds_the_whole_pack_and_checks_each_initializer_argument() {
    let source = r#"struct Row(H, *T)
  getter values : Tuple(*T)
  def initialize(@head : H, *@values : *T); end
  def packed : T; @values; end
  def extended : Tuple(H, *T, Symbol); end
end
"#;
    for (expr, ty) in [
        (
            "Row(Bool, Int32, String).new(true, 1, \"x\").values",
            "Tuple(Int32, String)",
        ),
        (
            "Row(Bool, Int32, String).new(true, 1, \"x\").packed",
            "Tuple(Int32, String)",
        ),
        (
            "Row(Bool, Int32, String).new(true, 1, \"x\").extended",
            "Tuple(Bool, Int32, String, Symbol)",
        ),
        ("Row(Bool).new(true).values", "Tuple()"),
        ("Row(Bool).new(true).extended", "Tuple(Bool, Symbol)"),
        ("Row(Bool, Int32, String).new(true, \"x\", 1)", "_"),
        ("Row(Bool, Int32, String).new(true, 1)", "_"),
        ("Row(Bool).new(true, 1)", "_"),
    ] {
        let result = ask(&format!("{source}v = {expr}\n¦v"), "hover");
        assert_eq!(result["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
}

#[test]
fn a_getter_can_supply_an_included_generic_to_an_inherited_overload() {
    let code = r#"module Stream(T); end
module Art
  class Pixel; end
  struct Frame
    include Stream(Pixel)
  end
  class Canvas
    getter colors : Frame = Frame.new
    def mix(color : Nil); end
    def mix(color : Pixel); end
    def mix(colors : Stream(Pixel)); end
  end
  class View < Canvas; end
end
def paint(view : Art::View)
  view.mi¦x view.colors
end"#;
    let targets = ask(code, "definition");
    assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
    assert_eq!(
        targets[0]["range"]["start"],
        json!({"line":10,"character":8})
    );
}

#[test]
fn ancestor_arguments_are_instantiated_on_both_sides_of_the_call() {
    for (arg, result) in [
        ("Leaf(Int32)", "Symbol"),
        ("Leaf(String)", "Bool"),
        ("Leaf(Float32)", "Nil"),
        ("Leaf(Int32) | Leaf(String)", "Bool | Symbol"),
    ] {
        let code = format!(
            r#"module Stream(T); end
class Base(V)
  include Stream(Array(V))
end
class Leaf(U) < Base(U); end
class Sink(T)
  def put(xs : Stream(Array(T))) : Symbol; end
  def put(xs : Stream(Array(String))) : Bool; end
  def put(xs) : Nil; end
end
def test(sink : Sink(Int32), xs : {arg})
  result = sink.put(xs)
  res¦ult
end"#
        );
        let hover = ask(&code, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {result}"),
            "{code}: {hover}"
        );
    }
}

#[test]
fn a_nested_wildcard_accepts_only_its_slot_and_yields_to_an_exact_match() {
    for (arg, result) in [
        ("Hash(String, Array(Int32))", "Bool"),
        ("Hash(String, Array(Char))", "Symbol"),
        ("Hash(Int32, Array(Char))", "Nil"),
        ("Hash(String, Char)", "Nil"),
    ] {
        let code = format!(
            r#"def pick(v : Hash(String, Array(_))) : Symbol; end
def pick(v : Hash(String, Array(Int32))) : Bool; end
def pick(v) : Nil; end
def test(value : {arg})
  result = pick(value)
  res¦ult
end"#
        );
        let hover = ask(&code, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {result}"),
            "{code}: {hover}"
        );
    }
}

#[test]
fn unknown_elements_keep_plausible_overloads_without_erasing_known_slots() {
    for (value, expected) in [
        ("[missing]", "~Symbol"),
        ("flag ? [missing] : missing", "~Symbol"),
        ("flag ? [missing] : [1]", "~Symbol"),
        ("[\"ok\"]", "Symbol"),
    ] {
        let code = format!(
            r#"def choose(xs : Array(String)) : Symbol; end
def demo(flag : Bool)
  values = {value}
  result = cho¦ose(values)
  result
end"#
        );
        let defs = ask(&code, "definition");
        assert_eq!(defs[0]["range"]["start"]["line"], 0, "{code}: {defs}");
        let hover = ask(
            &code.replace('¦', "").replace("  result\n", "  res¦ult\n"),
            "hover",
        );
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{code}: {hover}"
        );
    }
}

#[test]
fn open_slots_do_not_disprove_the_fallback_or_match_conflicting_siblings() {
    let code = r#"def choose(xs : Hash(String, Array(Int32))) : Symbol; end
def choose(xs : Hash(Int32, Array(Int32))) : Bool; end
def choose(xs) : String; end
def demo
  values = {"key" => [missing]}
  result = choose(values)
  res¦ult
end"#;
    let hover = ask(code, "hover");
    assert_eq!(
        hover["contents"]["value"], "result : ~(String | Symbol)",
        "{hover}"
    );
}

#[test]
fn another_argument_can_independently_rule_out_an_open_overload() {
    let code = r#"def choose(xs : Array(String), mode : Int32) : Symbol; end
def choose(xs, mode : Bool) : Bool; end
def demo
  result = choose([missing], true)
  res¦ult
end"#;
    let hover = ask(code, "hover");
    assert_eq!(hover["contents"]["value"], "result : Bool", "{hover}");
}
