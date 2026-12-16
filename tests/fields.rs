//! Backing fields must work across files, even when the declaring file is closed.
use serde_json::{Value, json};
use uvite::Server;

const LIB: &str = "file:///models.cr";
const MAIN: &str = "file:///main.cr";

fn query(lib: &str, usage: &str, method: &str) -> Value {
    let mut s = Server::default();
    s.request(json!({"method":"uvite/file","params":{"uri":LIB,"text":lib}}));
    let source = format!("require \"./models\"\n{usage}");
    let (prefix, _) = source.split_once('¦').unwrap();
    let line = prefix.matches('\n').count();
    let col = prefix.rsplit('\n').next().unwrap().encode_utf16().count();
    let source = source.replace('¦', "");
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":MAIN, "text":source, "version":1
        }}}),
    );
    let pos = json!({"line":line, "character":col});
    let result = s
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":MAIN},"position":pos,
                "range":{"start":{"line":0,"character":0},"end":pos}
            }}),
        )
        .unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

fn hover(lib: &str, usage: &str, expected: &str) {
    assert_eq!(
        query(lib, usage, "hover")["contents"]["value"],
        expected,
        "{usage}"
    );
}

fn definition(lib: &str, usage: &str, line: usize, col: usize) {
    let targets = query(lib, usage, "definition");
    assert_eq!(targets.as_array().unwrap().len(), 1, "{usage}: {targets}");
    assert_eq!(targets[0]["uri"], LIB, "{usage}");
    assert_eq!(
        targets[0]["range"]["start"],
        json!({"line":line, "character":col}),
        "{usage}"
    );
}

#[test]
fn property_constructor_supplies_a_namespaced_field_to_reopened_types() {
    let lib = r#"module App
  class Tracker
    def stage(label : String, &); yield; end
  end
  class Runner
    property tracker = Tracker.new
  end
end
class Tracker
  def wrong; end
end"#;
    let usage = |expr: &str| format!("class App::Runner\n def execute\n  {expr}\n end\nend");
    definition(lib, &usage("@tracker.sta¦ge(\"a\") { 1 }"), 2, 8);
    definition(lib, &usage("@tra¦cker"), 5, 13);
    hover(
        lib,
        &usage("result = @tracker\n  res¦ult"),
        "result : App::Tracker",
    );
    hover(
        lib,
        &usage("result = tracker\n  res¦ult"),
        "result : App::Tracker",
    );
    let choices = query(lib, &usage("@tracker.¦"), "completion");
    let choices = choices.as_array().unwrap();
    assert!(choices.iter().any(|item| item["label"] == "stage"));
    assert!(!choices.iter().any(|item| item["label"] == "wrong"));
}

#[test]
fn typed_getter_and_setter_win_over_untyped_parameters_and_nil_defaults() {
    let lib = r#"class String
  def starts_with?(s : String); end
  def starts_with?(c : Char); end
end
class Route
  getter path : String
  setter path : String
  def initialize(@path = ""); end
  def initialize(@path, extra : Bool); end
end"#;
    let usage = |expr: &str| format!("class Route\n def absolute?\n  {expr}\n end\nend");
    definition(lib, &usage("@path.starts¦_with?(\"//\")"), 1, 6);
    definition(lib, &usage("@path.starts¦_with?('/')"), 2, 6);
    hover(lib, &usage("@pa¦th"), "@path : String");
    let hints = query(
        lib,
        "class Route\n def initialize(@path = nil); end\nend¦",
        "inlayHint",
    );
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["label"] == ": String" && h["position"]["line"] == 2),
        "{hints}"
    );
}

#[test]
fn inherited_fields_specialize_restrictions_in_their_declaring_scope() {
    let lib = r#"module Domain
  class Item
    def label; end
  end
  class Base(T)
    property row : T
    getter items : Array(T)
    def first; @row; end
  end
  class Store < Base(Item)
  end
end"#;
    definition(
        lib,
        "class Domain::Store\n def view; @row.la¦bel; end\nend",
        2,
        8,
    );
    definition(lib, "Domain::Store.new.first.la¦bel", 2, 8);
    hover(
        lib,
        "class Domain::Store\n def view; xs = @items; x¦s; end\nend",
        "xs : Array(Domain::Item)",
    );
}

#[test]
fn accessor_storage_follows_crystal_nilability_and_does_not_leak_class_properties() {
    let lib = r#"class Config
  property! user : String
  getter cached : String { "value" }
  getter? online = true
  setter path : String
  class_property total : Int32
end"#;
    let usage = |expr: &str| format!("class Config\n def check; value = {expr}; va¦lue; end\nend");
    for (expr, ty) in [
        ("@user", "String?"),
        ("user", "String"),
        ("user?", "String?"),
        ("@cached", "String?"),
        ("cached", "String"),
        ("@online", "Bool"),
        ("@path", "String"),
    ] {
        hover(lib, &usage(expr), &format!("value : {ty}"));
    }
    assert_eq!(query(lib, &usage("@total"), "hover"), Value::Null);
    assert_eq!(
        query(lib, "class Other\n def x; @us¦er; end\nend", "definition"),
        json!([])
    );
    assert_eq!(
        query(
            lib,
            "class Config\n def self.x; @us¦er; end\nend",
            "definition"
        ),
        json!([])
    );
}

#[test]
fn generic_constructor_defaults_keep_type_arguments() {
    let lib = r#"class Box(T)
  getter item : T
end
class Team
  property state = Box(String).new
end"#;
    hover(
        lib,
        "class Team\n def test; data = @state.item; da¦ta; end\nend",
        "data : String",
    );
    hover(lib, "box = Team.new.state\nbo¦x", "box : Box(String)");
}
