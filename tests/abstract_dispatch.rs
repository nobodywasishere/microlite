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

const LIB: &str = r#"module Syntax
  abstract class Expr; end
  class Leaf < Expr; end
  class Pair < Expr; end
  class Group < Pair; end
  class Missing < Expr; end
  class Result
    def type; end
  end
  class Tree
    getter exp : Expr
  end
  def self.resolve(x : Leaf); Result.new; end
  def self.resolve(x : Pair | Group); :pair; end
  def self.resolve(x : String); true; end
  def self.resolve(x : Expr?); raise "unsupported"; end
end"#;

#[test]
fn a_raising_fallback_does_not_hide_reachable_subclass_overloads() {
    let source = r#"def visit(tree : Syntax::Tree)
  item = Syntax.resolve(tree.exp)
  unless item.is_a?(Syntax::Result) && stable?(item.ty¦pe)
    raise "bad type"
  end
end"#;
    let targets = ask(LIB, source, "definition");
    assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
    assert_eq!(targets[0]["uri"], "file:///library.cr");
    assert_eq!(targets[0]["range"]["start"]["line"], 7);
}

#[test]
fn abstract_arguments_dispatch_only_to_compatible_restrictions() {
    for (ty, expected) in [
        ("Syntax::Expr", "Symbol | Syntax::Result"),
        ("Syntax::Expr?", "Symbol | Syntax::Result"),
        ("Syntax::Expr | String", "Bool | Symbol | Syntax::Result"),
        ("Syntax::Leaf", "Syntax::Result"),
        ("Syntax::Missing", "NoReturn"),
        ("Nil", "NoReturn"),
    ] {
        let source = format!("def visit(x : {ty})\n  result = Syntax.resolve(x)\n  res¦ult\nend");
        let hover = ask(LIB, &source, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{ty}: {hover}"
        );
    }
}

#[test]
fn other_arguments_still_rule_out_a_subclass_overload() {
    let library = r#"abstract class Base; end
class First < Base; end
class Second < Base; end
def pick(value : First, mode : Int32); value; end
def pick(value : Second, mode : String); value; end
def pick(value : Base, mode); raise "unsupported"; end"#;
    for (mode, expected) in [("1", "First"), ("\"ok\"", "Second"), ("false", "NoReturn")] {
        let source =
            format!("def visit(x : Base)\n  result = pick(mode: {mode}, value: x)\n  res¦ult\nend");
        let hover = ask(library, &source, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{mode}: {hover}"
        );
    }
}

#[test]
fn a_subclass_union_can_win_over_a_non_nullable_base() {
    let library = LIB.replace("Expr?", "Expr");
    let source = "def visit(x : Syntax::Expr)\n result = Syntax.resolve(x)\n res¦ult\nend";
    let hover = ask(&library, source, "hover");
    assert_eq!(
        hover["contents"]["value"],
        "result : Symbol | Syntax::Result"
    );
}

#[test]
fn matching_generic_ancestors_keep_their_type_arguments() {
    let library = r#"abstract class Packet(T); end
class Count < Packet(Int32); end
class Name < Packet(String); end
def read(v : Count); 1; end
def read(v : Name); true; end
def read(v : Packet); :other; end"#;
    for (ty, expected) in [
        ("Packet(String)", "Bool | Symbol"),
        ("Packet(Int32)", "Int32 | Symbol"),
        ("Packet(Bool)", "Symbol"),
    ] {
        let source = format!("def visit(x : {ty})\n  result = read(x)\n  res¦ult\nend");
        let hover = ask(library, &source, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{ty}: {hover}"
        );
    }
}

#[test]
fn unrestricted_overrides_cover_typed_ancestors_before_ranking_local_overloads() {
    let library = r#"abstract class Parent
  def visit(source : String) : Int32; 1; end
  def visit(source : String, mode : Bool) : Symbol; :pair; end
  def visit(source : String, &) : Float64; yield; 1.0; end
end
class Child < Parent
  def visit(source) : Bool; true; end
  def visit(source : Int32) : String; "child"; end
end"#;
    for (call, line, ty) in [
        (r#"vi¦sit("text")"#, 6, "Bool"),
        (r#"vi¦sit(source: "text")"#, 6, "Bool"),
        ("vi¦sit(1)", 7, "String"),
        (r#"vi¦sit("text", true)"#, 2, "Symbol"),
        (r#"vi¦sit("text") { }"#, 3, "Float64"),
    ] {
        let source = format!("result = Child.new.{call}");
        let targets = ask(library, &source, "definition");
        assert_eq!(targets.as_array().unwrap().len(), 1, "{call}: {targets}");
        assert_eq!(
            targets[0]["range"]["start"]["line"], line,
            "{call}: {targets}"
        );
        let hover = ask(
            library,
            &format!("{}\nres¦ult", source.replace('¦', "")),
            "hover",
        );
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {ty}"),
            "{call}"
        );
    }
}

#[test]
fn inherited_overloads_keep_named_arguments_and_optional_parameters() {
    let library = r#"class Parent
  def label(message : String); 1; end
  def read(value : String = ""); 1; end
end
class Child < Parent
  def label(text); true; end
  def read(value); true; end
end"#;
    for (call, line) in [
        (r#"la¦bel(message: "text")"#, 1),
        (r#"la¦bel(text: "text")"#, 5),
        ("re¦ad()", 2),
    ] {
        let targets = ask(library, &format!("Child.new.{call}"), "definition");
        assert_eq!(targets.as_array().unwrap().len(), 1, "{call}: {targets}");
        assert_eq!(
            targets[0]["range"]["start"]["line"], line,
            "{call}: {targets}"
        );
    }
}

#[test]
fn wildcard_overrides_still_reach_super_and_do_not_hide_other_receivers() {
    let library = r#"class Parent
  def visit(source : String) : Int32; 1; end
end
class Child < Parent
  def visit(source : _) : Bool; super(source); true; end
end
class Sibling < Parent; end"#;
    let targets = ask(library, r#"Child.new.vi¦sit("text")"#, "definition");
    assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
    assert_eq!(targets[0]["range"]["start"]["line"], 4);
    let targets = ask("", &library.replace("super", "su¦per"), "definition");
    assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
    assert_eq!(targets[0]["range"]["start"]["line"], 2);
    let targets = ask(
        library,
        r#"def run(obj : Child | Sibling)
  obj.vi¦sit("text")
end"#,
        "definition",
    );
    let mut lines: Vec<_> = targets
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [1, 4]);
}
