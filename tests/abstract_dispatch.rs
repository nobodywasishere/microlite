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

const MIXINS: &str = r#"module Source(T)
  def build
    Builder.new(self)
  end
end
module Ordered(T)
  include Source(T)
end
class Sequence
  include Ordered(String)
end
class Bag
  include Source(String)
end
class Builder(T)
  def self.new(a : Ordered(T)); 1; end
  def self.new(a : Source(T)); false; end
end"#;

#[test]
fn a_module_argument_can_dispatch_to_the_narrower_mixin_or_the_fallback() {
    for (ty, expected) in [
        ("Sequence", vec![15]),
        ("Bag", vec![16]),
        ("Ordered(String)", vec![15]),
        ("Source(String)", vec![15, 16]),
    ] {
        let source = format!("def visit(x : {ty})\n  Builder.ne¦w(x)\nend");
        let targets = ask(MIXINS, &source, "definition");
        let mut lines: Vec<_> = targets
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["range"]["start"]["line"].as_u64().unwrap())
            .collect();
        lines.sort();
        assert_eq!(lines, expected, "{ty}: {targets}");
    }
}

#[test]
fn a_module_method_body_has_no_evidence_for_one_specific_includer() {
    let source = MIXINS.replace("Builder.new(self)", "Builder.ne¦w(self)");
    let targets = ask("", &source, "definition");
    let mut lines: Vec<_> = targets
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    lines.sort();
    assert_eq!(lines, [16, 17], "{targets}");
}

#[test]
fn generic_mixins_do_not_consume_unknown_arguments_or_incompatible_slots() {
    let library = format!(
        "{MIXINS}\ndef pick(x : Ordered(String), y : Int32); 1; end\ndef pick(x : Source, y); false; end"
    );
    for (ty, mode, expected) in [
        ("Source(String)", "1", "Bool | Int32"),
        ("Source(String)", "false", "Bool"),
        ("Source(Int32)", "1", "Bool"),
        ("Sequence", "1", "Int32"),
        ("Sequence", "false", "Bool"),
    ] {
        let source = format!("def visit(x : {ty})\n  result = pick(x, {mode})\n  res¦ult\nend");
        let hover = ask(&library, &source, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{ty}: {hover}"
        );
    }
    let targets = ask(MIXINS, "def visit(x)\n  Builder.ne¦w(x)\nend", "definition");
    assert_eq!(targets.as_array().unwrap().len(), 2, "{targets}");
}

#[test]
fn earlier_viable_generic_overloads_win_even_when_the_broader_is_declared_first() {
    let library = format!(
        "{MIXINS}\ndef pick(x : Source(T)) forall T; 1; end\ndef pick(x : Ordered(T)) forall T; false; end"
    );
    for ty in ["Sequence", "Bag", "Source(String)", "Ordered(String)"] {
        let source = format!("def visit(x : {ty})\n  result = pick(x)\n  res¦ult\nend");
        let hover = ask(&library, &source, "hover");
        assert_eq!(
            hover["contents"]["value"], "result : Int32",
            "{ty}: {hover}"
        );
    }
}

#[test]
fn module_dispatch_preserves_the_actual_binding_and_filters_fixed_slots() {
    let library =
        format!("{MIXINS}\ndef pick(x : Ordered(Int32)); 1; end\ndef pick(x : Source); x; end");
    let source = "def visit(x : Source(String))\n  result = pick(x)\n  res¦ult\nend";
    let hover = ask(&library, source, "hover");
    assert_eq!(
        hover["contents"]["value"], "result : Source(String)",
        "{hover}"
    );
}

#[test]
fn indexed_sends_dispatch_module_arguments_the_same_way_as_open_calls() {
    let library = format!(
        "{MIXINS}\ndef pick(x : Ordered(T)) forall T; 1; end\ndef pick(x : Source(T)) forall T; false; end\ndef wrap(x : Source(String)); pick(x); end"
    );
    let source = "def visit(x : Source(String))\n  result = wrap(x)\n  res¦ult\nend";
    let hover = ask(&library, source, "hover");
    assert_eq!(
        hover["contents"]["value"], "result : Bool | Int32",
        "{hover}"
    );
}

#[test]
fn a_narrower_module_restriction_wins_regardless_of_order_or_reopenings() {
    for (first, second) in [
        (
            "def pick(x : Source); false; end",
            "def pick(x : Ordered); 1; end",
        ),
        (
            "def pick(x : Ordered); 1; end",
            "def pick(x : Source); false; end",
        ),
    ] {
        let library = format!("{MIXINS}\n{first}");
        for (ty, expected) in [
            ("Sequence", "Int32"),
            ("Bag", "Bool"),
            ("Sequence | Bag", "Bool | Int32"),
            ("Ordered(String)", "Int32"),
            ("Source(String)", "Bool | Int32"),
        ] {
            let source =
                format!("{second}\ndef visit(x : {ty})\n  result = pick(x)\n  res¦ult\nend");
            let hover = ask(&library, &source, "hover");
            assert_eq!(
                hover["contents"]["value"],
                format!("result : {expected}"),
                "{ty}: {hover}"
            );
        }
    }
}

#[test]
fn class_restrictions_are_compared_in_their_lexical_namespace() {
    let library = r#"module Model
  abstract class Root; end
  class Branch < Root; end
  class Leaf < Branch; end
  def self.pick(x : Root); 1; end
  def self.pick(x : Branch); true; end
end"#;
    let source = "class Branch; end\ndef run(x : Model::Leaf)\n  Model.pi¦ck(x)\nend";
    let targets = ask(library, source, "definition");
    assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
    assert_eq!(targets[0]["range"]["start"]["line"], 5);
}

#[test]
fn only_strictly_narrower_restrictions_win_ties() {
    let library = format!(
        "{MIXINS}\ndef pick(x : Source, y : Ordered); 1; end\ndef pick(x : Ordered, y : Source); false; end"
    );
    for params in ["x : Sequence, y : Sequence", "x : Sequence, y", "x, y"] {
        let source = format!("def visit({params})\n  pi¦ck(x, y)\nend");
        let targets = ask(&library, &source, "definition");
        assert_eq!(targets.as_array().unwrap().len(), 2, "{params}: {targets}");
    }
    let library = r#"module First; end
module Second; end
class Both
  include First
  include Second
end
def pick(x : First); true; end
def pick(x : Second); false; end"#;
    let targets = ask(library, "pi¦ck(Both.new)", "definition");
    assert_eq!(targets.as_array().unwrap().len(), 2, "{targets}");
}

#[test]
fn partial_argument_evidence_preserves_the_broader_overload() {
    let lib = format!("{MIXINS}\ndef pick(x : Source); false; end\ndef pick(x : Ordered); 1; end");
    let targets = ask(
        &lib,
        "def test(flag)\n  value = flag ? Sequence.new : unknown\n  pi¦ck(value)\nend",
        "definition",
    );
    assert_eq!(targets.as_array().unwrap().len(), 2, "{targets}");
}
