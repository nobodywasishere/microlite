use microlite::Server;
use serde_json::{Value, json};

fn query(method: &str, marked: &str) -> Value {
    let mut server = Server::default();
    let uri = "file:///main.cr";
    let (before, after) = marked.split_once('¦').unwrap();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri": uri, "version":1, "text":format!("{before}{after}")
        }}}),
    );
    server.request(json!({"id":1, "method":format!("textDocument/{method}"), "params":{
        "textDocument":{"uri":uri},
        "position":{"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()},
        "range":{"start":{"line":0,"character":0},"end":{"line":marked.lines().count(),"character":0}}
    }})).unwrap()["result"].clone()
}

fn check(ty: &str, body: &str, expected: &str) {
    let text = format!("def scan(& : Int32 ->); end\ndef test(x : {ty})\n  {body}\nend\n");
    assert_eq!(
        query("hover", &text)["contents"]["value"],
        format!("x : {expected}"),
        "{text}"
    );
}

#[test]
fn type_tests_narrow_both_branches_and_short_circuit_operands() {
    for (body, ty) in [
        ("if x.is_a?(String); ¦x; end", "String"),
        ("if x.is_a?(String); nil; else; ¦x; end", "Int32?"),
        ("if x.nil?; ¦x; end", "Nil"),
        (
            "if x.nil?; nil; elsif x.is_a?(Int32); nil; else; ¦x; end",
            "String",
        ),
        ("¦x unless x.is_a?(String)", "Int32?"),
        ("x.is_a?(String) && ¦x", "String"),
        ("x.nil? || ¦x", "Int32 | String"),
        ("x.is_a?(Number) ? ¦x : 0", "Int32"),
        ("x.is_a?(String | Int32) ? 0 : ¦x", "Nil"),
        ("if !x.nil? && !x.is_a?(String); ¦x; end", "Int32"),
        ("if x.nil? || x.is_a?(Int32); ¦x; end", "Int32?"),
        ("if x.nil? || other; ¦x; end", "Int32 | String | Nil"),
    ] {
        check("String | Int32 | Nil", body, ty);
    }
}

#[test]
fn false_is_a_possible_bool_on_either_side_of_a_truth_check() {
    check("Bool | Nil | String", "if x; ¦x; end", "Bool | String");
    check("Bool | Nil | String", "unless x; ¦x; end", "Bool?");
    check("Bool?", "x || ¦x", "Bool?");
    check("Bool?", "x && ¦x", "Bool");
    check("Bool?", "if x.nil?; ¦x; end", "Nil");
    check("Bool?", "unless x.nil?; ¦x; end", "Bool");
}

#[test]
fn only_paths_past_guaranteed_exits_keep_the_guard() {
    for body in [
        "return if x.nil?; ¦x",
        "return unless x; other; ¦x",
        "raise \"missing\" unless x; ¦x",
        "if x.nil?; return; end; ¦x",
        "if x; other; else; return; end; ¦x",
        "if x.nil?; if other; return; else; raise; end; end; ¦x",
        "unless x; return; end; ¦x",
        "x || return; ¦x",
        "list.each { next unless x; ¦x }",
    ] {
        check("String?", body, "String");
    }
    check("Int32 | String", "return if x.is_a?(Int32); ¦x", "String");
    check(
        "Int32 | String",
        "return unless x.is_a?(Int32); ¦x",
        "Int32",
    );
    check("String?", "if x.nil?; return if other; end; ¦x", "String?");
    check("String?", "if other; return unless x; end; ¦x", "String?");
    check("String?", "list.each { next unless x }; ¦x", "String?");
}

#[test]
fn type_cases_apply_prior_exclusions_and_preserve_type_arguments() {
    for (body, expected) in [
        ("case x; when String, Int32 then ¦x; end", "Int32 | String"),
        ("case x; when nil then ¦x; end", "Nil"),
        ("case x; when Array then ¦x; end", "Array(Int32)"),
        (
            "case x; when String then 1; when Array(Int32) then 2; else ¦x; end",
            "Int32?",
        ),
        (
            "case x; when Int32 then 1; when Number, String then ¦x; end",
            "String",
        ),
        ("case x; when 1 then 2; when Int32 then ¦x; end", "Int32"),
        (
            "case x; in String then 1; in Array(Int32) then ¦x; in Int32, Nil then 2; end",
            "Array(Int32)",
        ),
    ] {
        check("Array(Int32) | String | Int32 | Nil", body, expected);
    }
}

#[test]
fn guards_follow_the_binding_and_respect_reassignment() {
    check(
        "Int32 | String",
        "if x.is_a?(String); x = 1; ¦x; end",
        "Int32",
    );
    check(
        "Int32 | String",
        "if x.is_a?(String); x; end; ¦x",
        "Int32 | String",
    );
    check("String?", "return unless x; x = nil; ¦x", "Nil");
    check("String?", "if y; ¦x; end", "String?");
    check("String?", "if x.empty?; ¦x; end", "String?");
    check("String?", "if x; scan { |x| ¦x }; end", "Int32");
    let assignment = "def get(a : String | Int32)\n if (x = a).is_a?(String)\n  ¦x\n end\nend\n";
    assert_eq!(
        query("hover", assignment)["contents"]["value"],
        "x : String"
    );
}

#[test]
fn type_checks_use_declared_parents_and_do_not_erase_generic_arguments() {
    let source = "module App; class Pet; end; class Cat < Pet; end; class Tree; end\ndef test(x : Tree | Cat)\n if x.is_a?(Pet)\n  ¦x\n end\nend\nend\n";
    assert_eq!(query("hover", source)["contents"]["value"], "x : App::Cat");
    check(
        "Array(String) | Array(Int32)",
        "if x.is_a?(Array(String)); ¦x; end",
        "Array(String)",
    );
    check(
        "Array(String) | Array(Int32)",
        "if x.is_a?(Array(String)); return; end; ¦x",
        "Array(Int32)",
    );
}

#[test]
fn joined_local_narrowing_drives_navigation_and_type_hints() {
    let text = "class A; def alpha : Int32; 1; end; end\nclass B; end\ndef test(flag : Bool)\n x = flag ? A.new : B.new\n if x.is_a?(A)\n  result = x.al¦pha\n end\nend\n";
    assert_eq!(query("definition", text)[0]["range"]["start"]["line"], 0);
    let hints = query("inlayHint", text);
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["position"]["line"] == 5 && h["label"] == ": Int32"),
        "{hints}"
    );
}

#[test]
fn unresolved_writes_keep_known_alternatives_and_type_tests_bound_unknowns() {
    for (assign, body, ty) in [
        ("x = unknown if flag", "¦x", "~Nil"),
        ("x = 1; x = unknown if flag", "¦x", "~Int32"),
        ("x = unknown; x = 1 if flag", "¦x", "~Int32"),
        ("if flag; x = unknown; else; x = 1; end", "¦x", "~Int32"),
        ("x = 1; x = unknown if flag", "if x; ¦x; end", "~Int32"),
        (
            "x = 1; x = unknown if flag",
            "unless x.nil?; ¦x; end",
            "~Int32",
        ),
        ("x = 1; x = unknown if flag", "if x.nil?; ¦x; end", "Nil"),
        (
            "x = 1; x = unknown if flag",
            "if x.is_a?(String); ¦x; end",
            "String",
        ),
        (
            "x = 1; x = unknown if flag",
            "unless x.is_a?(String); ¦x; end",
            "~Int32",
        ),
    ] {
        let text = format!("def test(flag : Bool)\n  {assign}\n  {body}\nend\n");
        assert_eq!(
            query("hover", &text)["contents"]["value"],
            format!("x : {ty}"),
            "{text}"
        );
    }
}

#[test]
fn a_positive_type_test_can_make_a_broad_member_more_specific() {
    for (body, ty) in [
        ("if x.is_a?(Int32); ¦x; end", "Int32"),
        ("unless x.is_a?(Int32); ¦x; end", "Number | String"),
        ("if x.is_a?(Int32 | Float32); ¦x; end", "Float32 | Int32"),
        (
            "case x; when String then 0; when Float then ¦x; end",
            "Float",
        ),
    ] {
        check("Number | String", body, ty);
    }
    let source = "module App; class Pet; end; class Cat < Pet; end; class Tree; end\ndef test(x : Tree | Pet)\n return unless x.is_a?(Cat)\n ¦x\nend\nend\n";
    assert_eq!(query("hover", source)["contents"]["value"], "x : App::Cat");
    check(
        "Array | Int32",
        "if x.is_a?(Array(String)); ¦x; end",
        "Array(String)",
    );
}

#[test]
fn subjectless_cases_apply_each_previous_failure_and_current_condition() {
    for (body, expected) in [
        ("case; when !x; nil; when other; ¦x; end", "Int32 | String"),
        (
            "case; when x.nil?; nil; when x.is_a?(Int32); nil; else; ¦x; end",
            "String",
        ),
        ("case; when x.nil?, x.is_a?(String); ¦x; end", "String?"),
        (
            "case; when x.nil?, x.is_a?(String); nil; else; ¦x; end",
            "Int32",
        ),
        ("case; when x.nil?, ¦x.size > 0; nil; end", "Int32 | String"),
        (
            "case; when x.is_a?(Int32), other; ¦x; end",
            "Int32 | String | Nil",
        ),
        (
            "case; when x.nil?; nil; when x; nil; end; ¦x",
            "Int32 | String | Nil",
        ),
    ] {
        check("String | Int32 | Nil", body, expected);
    }
}

#[test]
fn single_declared_bases_narrow_to_the_tested_subtype() {
    check("Number", "x.is_a?(Int32) && ¦x", "Int32");
    check("Number", "return if x.is_a?(Int32); ¦x", "Number");
    check("Array(Int32)", "if x.is_a?(Array); ¦x; end", "Array(Int32)");
    let text = "module App; class Node; end; class Leaf < Node; end\ndef read(x : Node)\n case x\n when Leaf then ¦x\n end\nend\nend\n";
    assert_eq!(query("hover", text)["contents"]["value"], "x : App::Leaf");
}

#[test]
fn guards_supply_types_for_unresolved_values_without_leaking_across_paths() {
    for (body, ty) in [
        ("x.is_a?(String) && ¦x", "String"),
        ("return unless x.is_a?(String); ¦x", "String"),
        ("case x; when String, Int32 then ¦x; end", "Int32 | String"),
        ("if x.is_a?(String) || flag; ¦x; end", "~String"),
        ("x = missing; if x.is_a?(String); ¦x; end", "String"),
        ("if (x = missing).is_a?(String); ¦x; end", "String"),
        ("unknown.each { |y| ¦y if y.is_a?(String) }", "String"),
    ] {
        let text = format!("def read(x)\n  {body}\nend\n");
        let name = if body.contains("¦y") { "y" } else { "x" };
        assert_eq!(
            query("hover", &text)["contents"]["value"],
            format!("{name} : {ty}"),
            "{text}"
        );
    }
    for body in [
        "if x.is_a?(String); use(x); end; ¦x",
        "if x.is_a?(String); x = missing; ¦x; end",
        "if x.is_a?(String); other.each { |x| ¦x }; end",
        "unless x.is_a?(String); ¦x; end",
        "if x; ¦x; end",
    ] {
        let text = format!("def read(x)\n  {body}\nend\n");
        assert_eq!(
            query("hover", &text)["contents"]["value"],
            "x : _",
            "{text}"
        );
    }
}

#[test]
fn guards_on_unknown_locals_drive_navigation_completion_and_hints() {
    let text = "class Item\n def price : Int32; 1; end\nend\ndef read\n x = unknown\n return unless x.is_a?(Item)\n amount = x.pr¦ice\nend\n";
    assert_eq!(query("definition", text)[0]["range"]["start"]["line"], 1);
    let items = query("completion", text);
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "price"),
        "{items}"
    );
    let hints = query("inlayHint", text);
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["position"]["line"] == 6 && h["label"] == ": Int32"),
        "{hints}"
    );
}

#[test]
fn case_value_constants_are_not_types() {
    for pattern in ["ANSWER", "State::Ready"] {
        let text = format!(
            "ANSWER = 42\nenum State; Ready; end\ndef read(x)\n case x\n when {pattern} then ¦x\n end\nend\n"
        );
        assert_eq!(
            query("hover", &text)["contents"]["value"],
            "x : _",
            "{text}"
        );
    }
}

#[test]
fn a_chained_write_initializes_the_local_on_the_branch_that_was_missing_it() {
    let source = r#"class Item
  def use; end
end
def build : Item
  Item.new
end
def get(item : Item?, cache)
  if item
    log(item)
  else
    cache[0] = item = build
  end
  it¦em
end"#;
    for branch in [
        "cache[0] = item = build",
        "cache.value = item = build",
        "copy = other = item = build",
        "cache[0] = (item = build)",
    ] {
        let source = source.replace("cache[0] = item = build", branch);
        let hint = query("hover", &source);
        assert_eq!(hint["contents"]["value"], "item : Item", "{branch}: {hint}");
        let result = query("definition", &source.replace("it¦em", "item.u¦se"));
        assert_eq!(result[0]["range"]["start"]["line"], 1, "{branch}: {result}");
        let guarded = source.replace(branch, &format!("{branch} if enabled"));
        assert_eq!(
            query("hover", &guarded)["contents"]["value"],
            "item : Item?",
            "{guarded}"
        );
    }
}

#[test]
fn chained_locals_flow_into_return_values_and_respect_shadowing() {
    for name in ["first", "second", "third"] {
        let source =
            format!("def value\n first = second = third = 42\n {name}\nend\nx = value\n¦x");
        let hint = query("hover", &source);
        assert_eq!(hint["contents"]["value"], "x : Int32", "{name}: {hint}");
    }
    check("String?", "cache[1] = x = 42; ¦x", "Int32");
    check("String?", "if cache[1] = x = 42; ¦x; end", "Int32");
    check(
        "String?",
        "if ready; cache[1] = x = 42; end; ¦x",
        "Int32 | String | Nil",
    );
    check("String?", "x = old = x || 42; ¦x", "Int32 | String");
    check(
        "String?",
        "cache[0] = x = 1; values.each { |x| y = x = true }; ¦x",
        "Int32",
    );
}

#[test]
fn guards_on_an_incoming_or_reassigned_value_survive_a_branch_join() {
    let template = r#"class Base
  def reset : Base; self; end
end
class Library < Base
  def flags; end
end
class Diagnostic
  def fail(message)
    ::raise message
  end
end
def prepare(entry : Base?, diag : Diagnostic)
  if entry
    CHECK
  else
    entry = Library.new
  end
  en¦try
end"#;
    for guard in [
        "return unless entry.is_a?(Library)",
        "unless entry.is_a?(Library); diag.fail(\"wrong\"); end",
        "diag.fail(\"wrong\") unless entry.is_a?(Library)",
    ] {
        for prefix in ["", "entry = entry.reset\n    "] {
            for suffix in ["", "\n    record(entry)"] {
                let source = template.replace("CHECK", &format!("{prefix}{guard}{suffix}"));
                let hover = query("hover", &source);
                assert_eq!(
                    hover["contents"]["value"], "entry : Library",
                    "{source}: {hover}"
                );
                let result = query("definition", &source.replace("en¦try", "entry.fl¦ags"));
                assert_eq!(result[0]["range"]["start"]["line"], 4, "{source}: {result}");
                let maybe = source.replace("::raise message", "message");
                if guard.contains("diag") {
                    let explicit =
                        source.replace("def fail(message)", "def fail(message) : NoReturn");
                    assert_eq!(
                        query("hover", &explicit)["contents"]["value"],
                        "entry : Library"
                    );
                    assert!(
                        query("definition", &maybe.replace("en¦try", "entry.fl¦ags"))
                            .as_array()
                            .is_none_or(Vec::is_empty),
                        "{maybe}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_guard_only_refines_the_branch_and_write_that_it_dominates() {
    check(
        "String | Int32",
        "if flag; return unless x.is_a?(String); end; ¦x",
        "Int32 | String",
    );
    check(
        "String | Int32",
        "if flag; return unless x.is_a?(String); x = 1; else; x = false; end; ¦x",
        "Bool | Int32",
    );
    check(
        "String | Int32",
        "if flag; if other; return unless x.is_a?(String); end; else; x = false; end; ¦x",
        "Bool | Int32 | String",
    );
    check(
        "String | Int32",
        "if flag; x = false; else; return unless x.is_a?(String); end; ¦x",
        "Bool | String",
    );
}

#[test]
fn open_union_navigation_requires_one_concrete_destination_when_an_arm_is_missing() {
    let lib = r#"class Record
  def save; end
end
class Other
  def save; end
end
def run(flag)
"#;
    for (value, expected) in [
        ("flag ? Record.new : (other ? nil : unknown)", true),
        ("flag ? nil : (other ? unknown : Record.new)", true),
        ("flag ? nil : Record.new", false),
        (
            "flag ? Record.new : (other ? nil : (third ? Other.new : unknown))",
            false,
        ),
        ("flag ? nil : unknown", false),
    ] {
        let src = format!("{lib}  item = {value}\n  item.sa¦ve\nend");
        let locations = query("definition", &src);
        if expected {
            assert_eq!(locations.as_array().unwrap().len(), 1, "{src}: {locations}");
            assert_eq!(locations[0]["range"]["start"]["line"], 1);
            assert!(query("prepareRename", &src).is_null(), "{src}");
        } else {
            assert_eq!(locations, json!([]), "{src}");
        }
    }
}

#[test]
fn abstract_receiver_calls_join_inferred_defaults_and_overrides_without_callers() {
    let program = r#"abstract class Parent
  def data; nil; end
  def base
    value = data
    va¦lue
  end
end
class Basic < Parent
end
class Detailed < Parent
  def data; "content"; end
end
class Unrelated
  def data; 42; end
end
class Child < Parent
  def data(other); true; end
end"#;
    for call in ["data", "self.data", "data()"] {
        let source = program.replace("value = data", &format!("value = {call}"));
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            "value : String?",
            "{call}"
        );
    }
    for (ty, expected) in [
        ("Parent", "String?"),
        ("Basic", "Nil"),
        ("Detailed", "String"),
    ] {
        let source = format!(
            "{}\ndef test(x : {ty}); v = x.data; ¦v; end",
            program.replace('¦', "")
        );
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            format!("v : {expected}")
        );
    }
    let unknown = program.replace(
        "class Basic < Parent",
        "class Basic < Parent\n  def data; missing; end",
    );
    assert_eq!(
        query("hover", &unknown)["contents"]["value"],
        "value : ~String?"
    );
    let contract = program.replace("def data; nil;", "def data : String?; nil;");
    assert_eq!(
        query("hover", &contract)["contents"]["value"],
        "value : String?"
    );
    let inherited = program
        .replace(
            "def data; \"content\"; end",
            "def data; val = super; val; end",
        )
        .replace('¦', "")
        .replace("super; val", "super; v¦al");
    assert_eq!(query("hover", &inherited)["contents"]["value"], "val : Nil");
}

#[test]
fn an_untyped_virtual_reader_preserves_block_receivers_across_a_nil_default() {
    let source = r#"class Object
  def pass(&); yield self; end
end
class Nil
  def pass(&); nil; end
end
abstract class Base
  def parent; nil; end
  def find; parent.pass(&.la¦bel); end
end
class Branch < Base
  def parent : Node; Node.new; end
end
class Node
  def label : String; end
end"#;
    let target = query("definition", source);
    assert_eq!(target.as_array().unwrap().len(), 1, "{target}");
    assert_eq!(target[0]["range"]["start"]["line"], 14);
}

#[test]
fn a_subclass_can_satisfy_a_module_guard_on_its_parent() {
    let prelude = r#"module App
  module Named
    def label : String; "name"; end
  end
  module Identified
    include Named
  end
  abstract class Base
    def group : Int32; 1; end
  end
  class Unrelated
    include Named
  end
  class Plain < Base; end
  class Child < Base; end
  class Child
    include Identified
  end
  class Other; end
  class Extended < Other
    extend Named
  end
  module Nested
    module Named; end
    class Item < Other
      include Named
    end
  end
"#;
    let source = |ty: &str, body: &str| {
        format!("{prelude}  def inspect_value(x : {ty})\n    {body}\n  end\nend\n")
    };
    for (ty, guard, expected) in [
        ("Base | Plain", "Named", "App::Child"),
        ("Named", "Base", "App::Child"),
        ("Child | Plain", "Named", "App::Child"),
        ("Plain", "Named", "NoReturn"),
        ("Other", "Named", "NoReturn"),
    ] {
        let text = source(ty, &format!("return unless x.is_a?({guard}); ¦x"));
        assert_eq!(
            query("hover", &text)["contents"]["value"],
            format!("x : {expected}"),
            "{text}"
        );
    }
    let text = source("Base | Unrelated", "return unless x.is_a?(Named); ¦x").replace(
        "class Plain < Base; end",
        "class Plain < Base; include Named; end",
    );
    assert_eq!(
        query("hover", &text)["contents"]["value"],
        "x : App::Child | App::Plain | App::Unrelated"
    );
    let text = source("Base", "return if x.is_a?(Named); ¦x");
    assert_eq!(query("hover", &text)["contents"]["value"], "x : App::Base");
    let text = source("Base", "return unless x.is_a?(Named); x.gro¦up");
    assert_eq!(query("definition", &text)[0]["range"]["start"]["line"], 8);
    let text = source(
        "Base",
        "return unless x.is_a?(Named); if x.is_a?(Unrelated); ¦x; end",
    );
    assert_eq!(query("hover", &text)["contents"]["value"], "x : NoReturn");
    let text = source("Base", "case x; when Named; x.la¦bel; end");
    assert_eq!(query("definition", &text)[0]["range"]["start"]["line"], 2);
}

#[test]
fn only_fully_unknown_receivers_offer_speculative_completions() {
    let at = |expr: &str| {
        query(
            "completion",
            &format!(
                r#"class Object
  def inspect; end
  private def hidden; end
end
class Known
  def find_known; end
end
class Other
  def find_other; end
  def self.find_class; end
  private def find_private; end
  protected def find_protected; end
end
def test(value, flag : Bool)
  partial = flag ? Known.new : value
  {expr}
end"#
            ),
        )
    };
    let bare = at("value.¦");
    assert_eq!(bare["isIncomplete"], true, "{bare}");
    assert_eq!(bare["items"].as_array().unwrap().len(), 1, "{bare}");
    assert_eq!(bare["items"][0]["label"], "inspect");
    let typed = at("value.find_¦");
    assert_eq!(typed["isIncomplete"], true);
    let labels: Vec<_> = typed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["find_known", "find_other"]);
    for expr in ["partial.find_¦", "Known.new.find_¦"] {
        let items = at(expr);
        assert_eq!(items.as_array().unwrap().len(), 1, "{expr} {items}");
        assert_eq!(items[0]["label"], "find_known");
    }
    assert_eq!(at("typo.find_¦"), json!([]));
}
