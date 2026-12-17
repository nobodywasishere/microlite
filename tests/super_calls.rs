//! super looks up an ancestor implementation with the enclosing method name.
//! The child declaration and top-level methods are never fallback candidates.
use microlite::Server;
use serde_json::{Value, json};

fn ask(source: &str, method: &str, parents: &str) -> Value {
    let (before, after) = source.split_once('¦').unwrap();
    let uri = "file:///app/main.cr";
    let mut server = Server::default();
    server.request(
        json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}),
    );
    if !parents.is_empty() {
        server.request(
            json!({"method":"microlite/file","params":{"uri":"file:///app/parent.cr","text":parents}}),
        );
    }
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{before}{after}")
        }}}),
    );
    let line = before.matches('\n').count();
    let character = before.rsplit('\n').next().unwrap().encode_utf16().count();
    server.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri},"position":{"line":line,"character":character},"newName":"changed"
    }})).unwrap()
}

fn lines(source: &str) -> Vec<u64> {
    let result = ask(source, "definition", "");
    result["result"]
        .as_array()
        .unwrap_or_else(|| panic!("{source}\n{result}"))
        .iter()
        .map(|d| d["range"]["start"]["line"].as_u64().unwrap())
        .collect()
}

#[test]
fn bare_super_forwards_positional_and_named_parameters_but_parentheses_are_explicit() {
    let parent = r#"class Parent
  def read; end
  def read(x : String); end
  def read(x : Int32); end
  def read(x : Int32, *, limit : Int32); end
  def read(x : Int32, *, count : Int32); end
  def read(x : Int32, &); yield; end
end"#;
    for (parameters, call, line) in [
        ("(x : Int32)", "su¦per", 3),
        ("(x : String)", "return su¦per unless done?", 2),
        ("(x : Int32)", "su¦per()", 1),
        ("(x : Int32)", "su¦per(\"explicit\")", 2),
        ("(x : String)", "su¦per 1", 3),
        ("(x : Int32, *, limit n : Int32)", "su¦per", 4),
        ("(x : Int32)", "su¦per(x, count: 3)", 5),
        ("(x : Int32)", "su¦per { 1 }", 6),
        ("(x : Int32, &)", "su¦per", 3),
        ("(x : String)", "su¦per(1) { 1 }", 6),
        ("(x : String, &handler)", "su¦per(1, &handler)", 6),
    ] {
        let source =
            format!("{parent}\nclass Child < Parent\n def read{parameters}\n  {call}\n end\nend");
        assert_eq!(lines(&source), [line], "{source}");
    }
}

#[test]
fn nearest_owner_uses_crystal_include_order_and_distinguishes_metaclass_methods() {
    let prefix = r#"class Parent
  def run; end
  def self.run; end
end
class Middle < Parent
end
module First
  def run; end
end
module Last
  def run; end
end
module Other
  def run(&); yield; end
end
class Child < Middle
  include First
  include Last
  include Other"#;
    for (method, call, line) in [
        ("run", "su¦per", 10),
        ("run", "su¦per { 1 }", 13),
        ("self.run", "su¦per", 2),
    ] {
        assert_eq!(
            lines(&format!("{prefix}\n  def {method}; {call}; end\nend")),
            [line]
        );
    }
    assert_eq!(
        lines(&format!("{prefix}\nend\ndef Child.run; su¦per; end")),
        [2]
    );
    assert_eq!(
        lines(&format!(
            "{prefix}\nend\nclass Child\n def run; su¦per; end\nend"
        )),
        [10]
    );
}

#[test]
fn overloaded_visitors_in_required_files_resolve_using_the_enclosing_parameter() {
    let parents = r#"module Language
  class Node; end
  class Block < Node; end
  class Call < Node; end
  class Visitor
    def visit(node : Node); end
    {% for name in %w[Block Call] %}
      def visit(node : Language::{{name.id}}); end
    {% end %}
    def visit(node); end
  end
end"#;
    let source = r#"require "./parent"
class Visitor < Language::Visitor
  def visit(node : Language::Block)
    valid?(node) && su¦per
  end
end"#;
    let defs = ask(source, "definition", parents);
    assert_eq!(defs["result"].as_array().unwrap().len(), 1, "{defs}");
    let target = &defs["result"][0];
    assert_eq!(target["uri"], "file:///app/parent.cr");
    assert_eq!(target["range"]["start"]["line"], 7);
    let hover = ask(source, "hover", parents);
    assert!(
        hover["result"]["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Language::Block"),
        "{hover}"
    );
}

#[test]
fn super_in_an_inner_block_reaches_a_generated_getter_in_a_parent() {
    let source = r#"class Failure
  getter message : String?
end
class Loader
  class LoadError < Failure
    def message
      String.build { |io| io << su¦per }
    end
  end
end"#;
    assert_eq!(lines(source), [1]);
}

#[test]
fn super_results_retain_inherited_generic_bindings_forwarded_arguments_and_self() {
    let prefix = r#"class Item
  def label; end
end
class Parent(T)
  def get : T; end
  def same : self; self; end
  def pass(x); x; end
end
class Child < Parent(Item)
  def child_only; end"#;
    for (method, call, expected) in [
        ("get", "super.lab¦el", 1),
        ("same", "super.child_o¦nly", 9),
        ("pass(x : Item)", "super.lab¦el", 1),
    ] {
        let source = format!("{prefix}\n  def {method}; {call}; end\nend");
        assert_eq!(lines(&source), [expected], "{source}");
    }
}

#[test]
fn no_matching_parent_means_no_free_function_and_no_keyword_rename() {
    for source in [
        "def super; end\nsu¦per",
        "def run; end\ndef run(x); su¦per; end",
        "def run; end\nclass Child; def run; su¦per; end; end",
        "class Parent; def self.run; end; end\nclass Child < Parent; def run; su¦per; end; end",
        "class Parent; def run; end; end\nclass Child < Parent; def self.run; su¦per; end; end",
    ] {
        assert!(lines(source).is_empty(), "{source}");
    }
    let source = "class Parent; def run; end; end\nclass Child < Parent; def run; su¦per; end; end";
    assert_eq!(lines(source), [0]);
    for method in ["prepareRename", "rename"] {
        let reply = ask(source, method, "");
        assert!(reply.get("error").is_some(), "{reply}");
    }
    let normal = "class Helper\n  def super; end\n  def run; self.su¦per; end\nend";
    assert_eq!(lines(normal), [1]);
}
