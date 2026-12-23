//! Backing fields must work across files, even when the declaring file is closed.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = "file:///models.cr";
const MAIN: &str = "file:///main.cr";

fn query(lib: &str, usage: &str, method: &str) -> Value {
    let mut s = Server::default();
    s.index_source(LIB, Some(lib), None);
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
fn class_storage_is_visible_from_both_sides_of_a_reopened_type() {
    let lib = "class Meter\n  @@count = 0\n  @count : String\n  def self.count; @@count; end\nend";
    for method in ["read", "self.read"] {
        let usage = format!("class Meter\n def {method}; ¦@@count; end\nend");
        hover(lib, &usage, "@@count : Int32");
        definition(lib, &usage, 1, 2);
    }
    hover(
        lib,
        "class Meter\n def read; ¦@count; end\nend",
        "@count : String",
    );
    hover(lib, "n = Meter.count\n¦n", "n : Int32");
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
    assert_eq!(
        query(lib, &usage("@total"), "hover")["contents"]["value"],
        "value : _"
    );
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

#[test]
fn a_raw_generic_owner_retains_the_structure_of_its_own_restrictions() {
    let lib = r#"struct Storage(T)
  def clear(count : Int32); end
end
class Buffer(T)
  @items : Storage(T)
end"#;
    definition(
        lib,
        "class Buffer(T)\n def drain; @items.cle¦ar(1); end\nend",
        1,
        6,
    );
    hover(
        lib,
        "class Buffer(T)\n def drain; @it¦ems; end\nend",
        "@items : Storage(T)",
    );
}

#[test]
fn defaults_and_direct_assignments_supply_other_methods_and_untyped_getters() {
    let lib = r#"class Route
  @prefix = "/"
  getter path
  def initialize(@path = "", @parts = [] of String)
    @headers = {} of String => String
  end
end"#;
    for (field, ty) in [
        ("@prefix", "String"),
        ("@path", "String"),
        ("@parts", "Array(String)"),
        ("@headers", "Hash(String, String)"),
        ("path", "String"),
    ] {
        hover(
            lib,
            &format!("class Route\n def test; v = {field}; ¦v; end\nend"),
            &format!("v : {ty}"),
        );
    }
}

#[test]
fn constructor_overloads_join_known_and_unknown_writes() {
    let lib = r#"class Report
  def initialize(@value : Int32); end
  def initialize(@value : String); end
  def initialize(code : Bool); @value = external(code); end
  def read; @value; end
end"#;
    hover(
        lib,
        "class Report\n def check; @va¦lue; end\nend",
        "@value : ~(Int32 | String)",
    );
    hover(lib, "v = Report.new(1).read\n¦v", "v : ~(Int32 | String)");
}

#[test]
fn initializers_can_forward_restrictions_but_must_respect_reassignments() {
    let lib = r#"class Data
  def initialize(label incoming : String, count : Int32)
    @name = incoming
    count = false
    @count = count
  end
end"#;
    hover(
        lib,
        "class Data\n def test; @na¦me; end\nend",
        "@name : String",
    );
    assert_eq!(
        query(
            lib,
            "class Data\n def test; c = @count; ¦c; end\nend",
            "hover"
        )["contents"]["value"],
        "c : Bool"
    );
}

#[test]
fn lazy_fields_disambiguate_overloads_in_the_callers_namespace() {
    let lib = r#"module Model
  class Position
    def offset; 1; end
  end
  class Token
    @start : Position?
    def start
      @start ||= Position.new
    end
  end
  class Base
    getter token : Token
    @finish : Position?
    def finish
      @finish ||= Position.new
    end
  end
  class Entry
    def tag(position : Position?); self; end
    def tag(entry : Entry); self; end
  end
end"#;
    for expression in [
        "p = @token.start\n Entry.new.ta¦g(p)",
        "Entry.new.ta¦g(finish)",
        "Entry.new.tag(@token.start).ta¦g(finish)",
    ] {
        let usage = format!(
            "class Position; end\nmodule Model\n class Reader < Base\n def run\n {expression}\n end\n end\nend"
        );
        definition(lib, &usage, 18, 8);
    }
    definition(lib, "Model::Token.new.start.off¦set", 2, 8);
    hover(lib, "p = Model::Token.new.start\n¦p", "p : Model::Position");
}

#[test]
fn logical_assignment_summaries_join_only_possible_values_and_keep_unknown_paths() {
    for (restriction, body, expected) in [
        ("String?", "@item ||= \"default\"", "String"),
        ("String?", "@item ||= missing", "~String"),
        ("String?", "@item ||= nil", "String?"),
        ("Bool?", "@item ||= false", "Bool"),
        (
            "Bool | Int32 | Nil",
            "@item ||= \"x\"",
            "Bool | Int32 | String",
        ),
        (
            "Bool | Int32 | Nil",
            "@item &&= \"x\"",
            "Bool | String | Nil",
        ),
        ("Int32?", "@item &&= \"x\"", "String?"),
        ("Int32", "@item ||= missing", "Int32"),
        ("Nil", "@item &&= missing", "Nil"),
        ("String?", "@item ||= fallback", "String"),
        (
            "String?",
            "fallback = :ok; @item ||= fallback",
            "String | Symbol",
        ),
        ("String?", "fallback = nil; fallback ||= 1", "Int32"),
        ("String?", "return @item ||= \"x\"", "String"),
    ] {
        let lib =
            format!("class Store\n @item : {restriction}\n def get(fallback)\n {body}\n end\nend");
        hover(
            &lib,
            "result = Store.new.get(\"a\")\nres¦ult",
            &format!("result : {expected}"),
        );
    }
    let lib = "class Store(T)\n @cached : T?\n def get(default : T); @cached ||= default; end\nend";
    hover(
        lib,
        "result = Store(String).new.get(\"a\")\nres¦ult",
        "result : String",
    );
}

#[test]
fn lazy_accessors_use_the_generated_readers_receiver_including_nested_blocks() {
    let header = "class Card
  getter title : String
  def label : String; end
  def self.label : Bool; end";
    for body in [
        "getter row : String { la¦bel }",
        "property row : String do\n    self.la¦bel\n  end",
        "private getter? ready : Bool do\n    items.any? { |item| item == la¦bel }\n  end",
        "protected property? ready : Bool { !!la¦bel }",
    ] {
        let usage = format!("{header}\n  {body}\nend");
        hover("", &usage, "def label : String");
    }
    let field = format!("{header}\n  getter row : String {{ @ti¦tle }}\nend");
    assert_eq!(
        query("", &field, "definition")[0]["range"]["start"],
        json!({"line":2,"character":9})
    );
}

#[test]
fn unrelated_type_level_blocks_and_class_accessors_stay_in_class_scope() {
    for body in [
        "class_getter row : Bool { la¦bel }",
        "class_property row : Bool { self.la¦bel }",
        "build(:row) { la¦bel }",
        "Other.getter(:row) { la¦bel }",
        "getter(:row)\n  configure do\n    la¦bel\n  end",
    ] {
        let usage = format!(
            "class Card\n  def label : String; end\n  def self.label : Bool; end\n  {body}\nend"
        );
        hover("", &usage, "def self.label : Bool");
    }
}

#[test]
fn a_write_with_unknown_result_keeps_the_storage_type_of_instance_fields() {
    let lib = r#"class Buffer(T)
  def grow; end
end
class Bucket(T)
  @store : Buffer(T)
  def initialize
    @store = Buffer(T).new
    @other = Buffer(T).new
  end
end
class Text
  # A local send alone cannot distinguish Buffer from Text.
  def grow; end
  def trim; end
end"#;
    for write in [
        "@store = resize",
        "@store, length = resize",
        "@store, length = resize, 2",
    ] {
        let usage = format!("class Bucket(T)\n def update\n  {write}\n  @store.gr¦ow\n end\nend");
        definition(lib, &usage, 1, 6);
        let usage = usage.replace("@store.gr¦ow", "copy = @store\n  co¦py");
        hover(lib, &usage, "copy : Buffer(T)");
    }
    // The constructor already fixes the type of @other.
    let usage = "class Bucket(T)\n def update\n  @other = resize\n  @other.gr¦ow\n end\nend";
    definition(lib, usage, 1, 6);
    for (method, field) in [("self.update", "@store"), ("update", "store")] {
        let usage = format!(
            "class Bucket(T)\n def {method}\n  {field} = resize\n  {field}.gr¦ow\n end\nend"
        );
        assert_eq!(query(lib, &usage, "definition"), json!([]), "{usage}");
    }
}

#[test]
fn bang_getter_makes_the_outer_result_optional() {
    let lib = r#"class Config
  property! choice : Int32 | String
  property! items : Array(String?)
end"#;
    for (getter, expected) in [
        ("choice?", "Int32 | String | Nil"),
        ("items?", "Array(String?)?"),
        ("items", "Array(String?)"),
    ] {
        hover(
            lib,
            &format!("value = Config.new.{getter}\n¦value"),
            &format!("value : {expected}"),
        );
    }
}

#[test]
fn chained_constructor_writes_survive_closing_the_file() {
    let lib = r#"module Shop
  class Product
    def label; end
  end
  class Stock
    getter main, spare
    def initialize(table)
      table["main"] = product = @main = Product.new
      @other = @spare = Product.new
    end
  end
end
class Product; end"#;
    for field in ["main", "spare"] {
        definition(lib, &format!("Shop::Stock.new(table).{field}.la¦bel"), 2, 8);
        hover(
            lib,
            &format!("item = Shop::Stock.new(table).{field}\n¦item"),
            "item : Shop::Product",
        );
    }
    hover(
        lib,
        "class Shop::Stock\n def read; ¦@other; end\nend",
        "@other : Shop::Product",
    );
}

#[test]
fn nested_constructor_writes_supply_the_field_type() {
    for (source, ty) in [
        ("flag ||= @item = 3", "Int32"),
        ("run { @item = 3 }", "Int32?"),
        (
            "if condition; @item = 3; else; @item = 'c'; end",
            "Char | Int32",
        ),
        ("@item, @other = 3, 4", "Int32"),
    ] {
        let lib = format!("class Order\n def initialize\n  {source}\n end\nend");
        hover(
            &lib,
            "class Order\n def check; ¦@item; end\nend",
            &format!("@item : {ty}"),
        );
    }
}

#[test]
fn references_to_a_field_include_its_later_writes() {
    let source = "class Card\n def initialize(@caption : String?); end\n def clear; @caption = nil; end\n def read; @caption; end\nend";
    for prefix in [
        "class Card\n def initialize(@cap",
        "class Card\n def initialize(@caption : String?); end\n def clear; @cap",
        "class Card\n def initialize(@caption : String?); end\n def clear; @caption = nil; end\n def read; @cap",
    ] {
        let mut server = Server::default();
        server.request(
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":"file:///main.cr", "version":1, "text":source
            }}}),
        );
        let found = server
            .request(json!({"id":1, "method":"textDocument/references","params":{
                "textDocument":{"uri":"file:///main.cr"},
                "position":{"line":prefix.matches('\n').count(),
                    "character":prefix.rsplit('\n').next().unwrap().len()},
                "context":{"includeDeclaration":true}
            }}))
            .unwrap();
        let mut lines = found["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["range"]["start"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>();
        lines.sort();
        assert_eq!(lines, [1, 2, 3], "{prefix}");
    }
}

// Crystal joins every write it can type without a caller, in any method.
#[test]
fn later_writes_extend_the_type_of_a_field() {
    let lib = r#"class Item; end
class Other; end
class Order
  @count = 1
  @item = Item.new
  @untyped = 1
  @state = nil
  @@total = 1
  def initialize
    @count = "2" if ready?
    @code = 0
  end
  def item=(other : Item | Other)
    @item = other
  end
  def change(value)
    [1].each { @code = 'c' }
    @untyped = value
    @late = 1
    @state = value
    text = "x"
    @text = text
  end
  def self.reset
    @@total = "none"
  end
end"#;
    for (field, ty) in [
        ("@count", "Int32 | String"),
        ("@item", "Item | Other"),
        ("@code", "Char | Int32"),
        ("@untyped", "Int32"),
        ("@late", "Int32?"),
        ("@text", "String?"),
        ("@state", "~Nil"),
        ("@@total", "Int32 | String"),
    ] {
        hover(
            lib,
            &format!("class Order\n def check; ¦{field}; end\nend"),
            &format!("{field} : {ty}"),
        );
    }
    // Crystal rejects this write because Order already fixes the type.
    let child = "class Child < Order\n def go; @count = 'c'; end\n def check; ¦@count; end\nend";
    hover(lib, child, "@count : Int32 | String");
    // No ancestor has this field, so the subclass introduces it.
    let child = "class Child < Order\n def go; @own = 'c'; end\n def check; ¦@own; end\nend";
    hover(lib, child, "@own : Char?");
}

#[test]
fn modules_and_subclass_values_keep_the_type_of_a_field() {
    let lib = r#"class Animal; end
class Dog < Animal; end
module Counted
  def count
    @count = 1
  end
end
class Late
  include Counted
  def initialize(@pet : Animal, @other : Animal?); end
  def set
    @pet = Dog.new
    @other = Dog.new
    @first = Dog.new
  end
  def replace
    @first = Animal.new
  end
end"#;
    for (field, ty) in [
        ("@pet", "Animal"),
        ("@other", "Animal?"),
        ("@first", "Animal?"),
        ("@count", "Int32?"),
    ] {
        for class in ["Late", "Later < Late"] {
            hover(
                lib,
                &format!(
                    "class {class}\n def go; @count = 'c'; end\n def check; ¦{field}; end\nend"
                ),
                &format!(
                    "{field} : {}",
                    if (class, field) == ("Late", "@count") {
                        "Char | Int32 | Nil"
                    } else {
                        ty
                    }
                ),
            );
        }
    }
}

#[test]
fn references_to_an_undeclared_field_include_subclass_writes() {
    let source = "class Card\n def clear; @late = 1; end\nend\nclass Card2 < Card\n def clear; @late = 3; end\n def read; @late; end\nend";
    for (line, character) in [(1, 13), (4, 13), (5, 12)] {
        let mut server = Server::default();
        server.request(
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":"file:///main.cr", "version":1, "text":source
            }}}),
        );
        let mut request = |method: &str| {
            let found = server
                .request(json!({"id":1, "method":method,"params":{
                    "textDocument":{"uri":"file:///main.cr"},
                    "position":{"line":line,"character":character},
                    "context":{"includeDeclaration":true}
                }}))
                .unwrap();
            let mut lines = found["result"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l["range"]["start"]["line"].as_u64().unwrap())
                .collect::<Vec<_>>();
            lines.sort();
            lines
        };
        assert_eq!(request("textDocument/references"), [1, 4, 5], "{line}");
        assert_eq!(request("textDocument/definition"), [1], "{line}");
    }
}

#[test]
fn uninitialized_storage_uses_its_written_type() {
    let lib = r#"struct StaticArray(T, N)
  def address; end
end
struct Buffer(Size)
  @data = uninitialized UInt8[Size]
  def initialize
    @next = uninitialized Pointer(Int32)
  end
end"#;
    definition(
        lib,
        "struct Buffer(Size)\n def get; @data.add¦ress; end\nend",
        1,
        6,
    );
    hover(
        lib,
        "struct Buffer(Size)\n def get; ¦@data; end\nend",
        "@data : StaticArray(UInt8, Size)",
    );
    hover(
        lib,
        "struct Buffer(Size)\n def get; ¦@next; end\nend",
        "@next : Pointer(Int32)",
    );
}

#[test]
fn field_copies_follow_declared_storage_across_reopenings_and_inheritance() {
    let lib = r#"class Base(T)
  getter source : T, copy
  def initialize(@source)
    @copy = @source
    @alias = @copy
  end
end
class Page < Base(String); end
class String
  def present; end
end"#;
    for field in ["@copy", "@alias"] {
        let usage = format!("class Page\n def check; {field}.pre¦sent; end\nend");
        definition(lib, &usage, 9, 6);
    }
    hover(lib, "x = Page.new(input).copy\n¦x", "x : String");
    hover(lib, "x = Base(Int32).new(input).copy\n¦x", "x : Int32");
}

#[test]
fn field_copy_cycles_stay_unknown_and_restrictions_win() {
    let lib = r#"class Node
  getter left, right, pinned : String
  def initialize
    @left = @right
    @right = @left
    @pinned = @right
  end
end"#;
    for (field, expected) in [("left", "_"), ("right", "_"), ("pinned", "String")] {
        hover(
            lib,
            &format!("class Node\n def read; ¦@{field}; end\nend"),
            &format!("@{field} : {expected}"),
        );
    }
}

#[test]
fn field_factories_use_indexed_result_types_and_preserve_unknowns() {
    let lib = r#"module Shop
  class SKU
    def self.lookup : SKU; end
    def self.lookup(code) : String; end
    def label; end
  end
  class Stock
    @next = SKU.lookup
    getter main
    def initialize
      @main = SKU.lookup
      @code = SKU.lookup(1)
    end
    def initialize(name)
      @main = name
    end
  end
end
class SKU
  def self.lookup : Bool; end
end"#;
    for (field, expected) in [
        ("@next", "Shop::SKU"),
        ("@code", "String"),
        ("@main", "~Shop::SKU"),
    ] {
        hover(
            lib,
            &format!("class Shop::Stock\n def read; ¦{field}; end\nend"),
            &format!("{field} : {expected}"),
        );
    }
    definition(
        lib,
        "class Shop::Stock\n def read; @next.la¦bel; end\nend",
        4,
        8,
    );
}

#[test]
fn typed_literals_and_accessor_factories_keep_their_member_results() {
    let lib = r#"class Hash(K,V)
  def freeze : self; self; end
end
class List(T)
  def self.empty : self; new; end
  def count; end
end
alias Names = List(String)
class Store
  property entries = Names.empty
  @records = ({} of String => Int32).freeze
end"#;
    hover(
        lib,
        "class Store\n def read; ¦@records; end\nend",
        "@records : Hash(String, Int32)",
    );
    hover(
        lib,
        "class Store\n def read; ¦@entries; end\nend",
        "@entries : List(String)",
    );
    definition(lib, "Store.new.entries.co¦unt", 5, 6);
}

#[test]
fn untyped_getter_hovers_show_the_inferred_type() {
    let lib = r#"class Parcel(T)
  def initialize(@item : T)
  end

  getter item
end
class Route
  getter path, typed : Int32 = 1
  getter? ready
  def initialize(@path = "", @ready = false)
  end
end"#;
    hover(
        lib,
        "parcel = Parcel.new(42)\nparcel.it¦em",
        "def item : Int32",
    );
    hover(lib, "Route.new.pa¦th", "def path : String");
    hover(lib, "Route.new.rea¦dy?", "def ready? : Bool");
    hover(lib, "Route.new.ty¦ped", "def typed : Int32");
}

#[test]
fn a_field_read_through_another_object_uses_that_objects_storage() {
    let lib = "class Note
  def initialize(@caption : String); end
end
class Crate(T)
  def initialize(@item : T); end
end
class Page
  def initialize(@caption : Int32); end
end
class Array(T)
  def map(& : T -> U) : Array(U) forall U; end
end";
    definition(lib, "Note.new(\"a\").@cap¦tion", 1, 17);
    definition(lib, "[Note.new(\"a\")].map(&.@cap¦tion)", 1, 17);
    for (usage, ty) in [
        ("x = Note.new(\"a\").@caption\nx¦", "x : String"),
        (
            "x = [Note.new(\"a\")].map(&.@caption)\nx¦",
            "x : Array(String)",
        ),
        ("x = Crate.new(1).@item\nx¦", "x : Int32"),
        (
            "x = (rand > 0.5 ? Note.new(\"a\") : Page.new(1)).@caption\nx¦",
            "x : Int32 | String",
        ),
        // The enclosing object's own field has the same name.
        (
            "class Book\n def initialize(@caption : Bool, note : Note)\n x = note.@caption\n x¦\n end\nend",
            "x : String",
        ),
    ] {
        hover(lib, usage, ty);
    }
    assert_eq!(query(lib, "missing.@cap¦tion", "definition"), json!([]));
}

#[test]
fn completion_describes_a_field_by_its_declaration_not_an_earlier_write() {
    let result = query(
        "",
        "class Source
  def reset
    @lines = nil
    @extra = 1
  end
  def show
    @¦
  end
  # Lines of code.
  @lines : Array(String)?
end",
        "completion",
    );
    let items = result
        .as_array()
        .or_else(|| result["items"].as_array())
        .unwrap();
    let detail = |label: &str| {
        let item = items.iter().find(|i| i["label"] == label).unwrap();
        (item["detail"].as_str().unwrap(), &item["documentation"])
    };
    let (lines, docs) = detail("@lines");
    assert_eq!(lines, "@lines : Array(String)?");
    assert!(docs.to_string().contains("Lines of code."), "{docs}");
    assert_eq!(detail("@extra").0, "@extra : Int32");
}
