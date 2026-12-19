use microlite::{IndexExt, Server, document::Document, index::Index, parser};
use serde_json::{Value, json};

const URI: &str = "file:///app/model.cr";

fn query(model: &str, source: &str, method: &str) -> Value {
    let mut server = Server::default();
    let uri = "file:///app/main.cr";
    let (left, right) = source.split_once('¦').unwrap();
    let text = format!("require \"./model\"\n{left}{right}");
    let position = json!({"line":1 + left.matches('\n').count(),
        "character":left.rsplit('\n').next().unwrap().encode_utf16().count()});
    server.request(json!({"method":"microlite/file","params":{"uri":URI,"text":model}}));
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":text}
    }}));
    let response = server
        .request(json!({"id":1,"method":format!("textDocument/{method}"),
        "params":{"textDocument":{"uri":uri},"position":position}}))
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

fn target(model: &str, source: &str, line: usize, col: usize, len: usize) {
    assert_eq!(
        query(model, source, "definition"),
        json!([{"uri":URI,"range":{
            "start":{"line":line,"character":col}, "end":{"line":line,"character":col+len}
        }}]),
        "{source}"
    );
}

#[test]
fn typed_property_predicates_navigate_and_return_bool() {
    let model = "module Prefs
  enum Unit
    Automatic = 0
    Imperial  = 2
  end
  class Context
    getter unit : Unit
  end
end";
    let check = "def view(ctx : Prefs::Context)\n  ctx.unit.imp¦erial?\nend";
    target(model, check, 3, 4, 8);
    assert_eq!(
        query(model, check, "hover")["contents"]["value"],
        "def imperial? : Bool"
    );
    let usage = "def view(ctx : Prefs::Context)\n  ok = ctx.unit.imperial?\n  o¦k\nend";
    assert_eq!(
        query(model, usage, "hover")["contents"]["value"],
        "ok : Bool"
    );
    let items = query(model, check, "completion");
    assert_eq!(items[0]["label"], "imperial?");
    assert_eq!(items[0]["textEdit"]["newText"], "imperial?");
    assert_eq!(items[0]["detail"], "Prefs::Unit#imperial? : Bool");
}

#[test]
fn case_predicates_survive_an_unfinished_sibling_condition() {
    let model = "enum Kind\n  Foo\n  Bar\n  Baz\nend";
    let source = "name = Kind::Foo\ncase name\nwhen .f¦oo?\n  # current\nwhen .\n  # next\nend";
    target(model, source, 1, 2, 3);
    assert_eq!(
        query(model, source, "hover")["contents"]["value"],
        "def foo? : Bool"
    );
    for source in [
        "name = Kind::Foo\ncase name\nwhen .foo?\n  # current\nwhen .¦\n  # next\nend",
        "case Kind::Foo\nwhen .¦\nend",
        "case Kind::Foo\nwhen .foo?, .¦\nend",
        "case Kind::Foo\nwhen .¦\nwhen .bar?\nend",
        "case Kind::Foo\nwhen .¦",
        "def check(name : Kind)\r\n  case name\r\n  in .¦\r\n  end\r\nend",
    ] {
        let items = query(model, source, "completion");
        for predicate in ["foo?", "bar?", "baz?"] {
            assert!(
                items
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["label"] == predicate),
                "{source}: {items}"
            );
        }
    }
    let items = query(model, "case Kind::Bar\nin .fo¦o?\nend", "completion");
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(
        items[0]["textEdit"],
        json!({"newText":"foo?", "range":{
            "start":{"line":2,"character":4}, "end":{"line":2,"character":8}
        }})
    );
    let items = query(model, "case Kind::Foo\nwhen .ba¦", "completion");
    assert_eq!(items.as_array().unwrap().len(), 2);
}

#[test]
fn case_calls_use_the_subject_and_dispatch_subsequent_methods_normally() {
    let model = "enum Kind\n  Foo\nend\nclass Item\n  getter kind : Kind\n  def ready?(flag : Bool) : Bool; flag; end\nend";
    target(
        model,
        "def check(item : Item)\ncase item\nwhen .re¦ady?(true)\nend\nend",
        5,
        6,
        6,
    );
    target(
        model,
        "def check(item : Item)\ncase item\nwhen .kind.f¦oo?\nend\nend",
        1,
        2,
        3,
    );
    for source in [
        "def check(item : Item)\ncase item\nwhen .kind.¦\nend\nend",
        "def check(item : Item)\ncase item.kind\nwhen .¦\nend\nend",
        "def check(item : Item)\ncase item\nwhen .ready?(true)\ncase item.kind\nwhen .¦\nend\nend\nend",
        "def check(item : Item)\ncase {item, item.kind}\nwhen {_, .¦}\nend\nend",
    ] {
        let items = query(model, source, "completion");
        assert_eq!(items[0]["label"], "foo?", "{source}: {items}");
        assert_eq!(
            items[1]["detail"], "Kind#value : Int32",
            "{source}: {items}"
        );
        assert_eq!(items.as_array().unwrap().len(), 2, "{source}: {items}");
    }
    target(
        model,
        "def check(item : Item)\ncase {item.kind, item}\nwhen {_, .read¦y?(true)}\nend\nend",
        5,
        6,
        6,
    );
    for source in [
        "case\nwhen .f¦oo?\nend",
        "case Kind::Foo\nwhen Kind::Foo\ncase\nwhen .f¦oo?\nend\nend",
        "case Kind::Foo\nwhen 1.f¦oo?\nend",
    ] {
        assert_eq!(query(model, source, "definition"), json!([]), "{source}");
    }
}

#[test]
fn predicate_spellings_follow_crystal_underscore() {
    let model = "enum Status\n  HTTPStatus\n  HTTP_CLIENT\n  XML2Parser\n  I2C\n  HOUR_24\n  CaféCrème\nend";
    let items = query(model, "def test(s : Status)\n s.¦\nend", "completion");
    let names = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    for name in [
        "http_status?",
        "http_client?",
        "xml2_parser?",
        "i2_c?",
        "hour_24?",
        "café_crème?",
    ] {
        assert!(names.contains(&name), "{name}: {items}");
    }
    target(model, "def test(s : Status)\n s.café_¦crème?\nend", 6, 2, 9);
    assert_eq!(
        query(model, "Status.http¦_status?", "definition"),
        json!([])
    );
}

#[test]
fn collisions_use_the_last_member_but_explicit_instance_methods_override() {
    let model = "enum Status
  HTTP_STATUS
  HTTPStatus
  Good
  Bad
  Slow
  def good? : String; \"yes\"; end
  def self.bad? : String; \"yes\"; end
  def slow?(limit : Int32) : Bool; true; end
end";
    target(model, "def run(s : Status); s.http_¦status?; end", 2, 2, 10);
    target(model, "def run(s : Status); s.go¦od?; end", 6, 6, 5);
    target(model, "def run(s : Status); s.ba¦d?; end", 4, 2, 3);
    target(model, "def run(s : Status); s.sl¦ow?; end", 5, 2, 4);
    target(model, "def run(s : Status); s.sl¦ow?(3); end", 8, 6, 5);
    let items = query(model, "def run(s : Status); s.go¦; end", "completion");
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["detail"], "Status#good? : String");
}

#[test]
fn flags_generate_none_but_only_literal_members_have_other_predicates() {
    let model = "@[::Flags]\n@[Other]\nprivate enum Mode : UInt8\n  ReadOnly\n  Write\nend";
    target(model, "def use(m : Mode); m.no¦ne?; end", 2, 13, 4);
    target(model, "def use(m : Mode); m.read_¦only?; end", 3, 2, 8);
    assert_eq!(
        query(model, "def use(m : Mode); m.al¦l?; end", "definition"),
        json!([])
    );
    for usage in ["Mode::No¦ne", "Mode::Al¦l"] {
        target(model, usage, 2, 13, 4);
    }
    let explicit = "@[Flags]\nenum Mode\n  None = 0\n  Read\nend";
    target(explicit, "def use(m : Mode); m.no¦ne?; end", 2, 2, 4);
    let ordinary = "@[Custom::Flags]\nenum Mode\n  Read\nend";
    assert_eq!(
        query(ordinary, "def use(m : Mode); m.no¦ne?; end", "definition"),
        json!([])
    );
}

#[test]
fn generated_methods_and_constants_are_hidden_from_the_outline() {
    let model = "@[Flags]\nenum Mode\n  Read = 1\n  Write\n  def helper; end\nend";
    let doc = Document::new(&mut parser(), model.into(), 1);
    let symbols = Index::collect(&doc).symbols();
    let names = symbols[0]["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Read", "Write", "helper"]);
}

#[test]
fn member_constants_are_values_even_in_qualified_expressions() {
    let model = "@[Flags]\nenum IO::Mode\n  Read\n  Write\nend";
    target(model, "IO::Mode::Read.wr¦ite?", 3, 2, 5);
    target(model, "IO::Mode::All.re¦ad?", 2, 2, 4);
    target(model, "mode = IO::Mode::None\nmode.no¦ne?", 1, 5, 8);
    assert_eq!(
        query(model, "IO::Mode::Read.w¦", "completion")[0]["label"],
        "write?"
    );
    assert_eq!(query(model, "IO::Mode.w¦", "completion"), json!([]));
}

#[test]
fn a_reopened_enum_can_override_an_implicit_predicate_from_another_file() {
    let model = "enum Status\n  # Member docs\n  Good\nend";
    let source = "enum Status\n  def good? : String; \"yes\"; end\nend\nStatus::Good.go¦od?";
    assert_eq!(
        query(model, source, "definition"),
        json!([{
            "uri":"file:///app/main.cr","range":{"start":{"line":2,"character":6},"end":{"line":2,"character":11}}
        }])
    );
    assert_eq!(
        query(model, source, "hover")["contents"]["value"],
        "def good? : String"
    );
    assert_eq!(
        query(model, source, "completion")[0]["detail"],
        "Status#good? : String"
    );
}

#[test]
fn enum_values_and_metaclasses_inherit_enum_instead_of_the_storage_type() {
    let model = "abstract struct Enum
  def to_i : Int32; end
  def self.from_value(value : Int) : self; end
end
struct UInt8
  def byte_only; end
  def self.byte_class_only; end
end
module App
  enum Mode : UInt8
    Idle
  end
  enum Exit
    Ok
  end
end";
    for name in ["App::Mode", "App::Exit"] {
        target(
            model,
            &format!("def show(v : {name}); v.to_¦i; end"),
            1,
            6,
            4,
        );
        target(model, &format!("::{name}.from_¦value(1)"), 2, 11, 10);
        target(model, &format!("{name}.from_value(1).to_¦i"), 1, 6, 4);
    }
    target(model, "App::Mode.from_value(1).id¦le?", 10, 4, 4);
    for source in [
        "App::Mode::Idle.byte_¦only",
        "App::Mode.byte_¦class_only",
        "App::Mode.to_¦i",
        "App::Mode::Idle.from_¦value(1)",
    ] {
        assert_eq!(query(model, source, "definition"), json!([]), "{source}");
    }
}

#[test]
fn reopened_enum_methods_override_the_inherited_contract() {
    let model = "abstract struct Enum
  def label : String; end
  def self.pick(n : Int) : self; end
end
enum Status
  Ready
end
enum Status
  def label : String; end
  def self.pick(n : Int) : self; end
end";
    target(model, "Status::Ready.la¦bel", 8, 6, 5);
    target(model, "Status.pi¦ck(1)", 9, 11, 4);
}

#[test]
fn value_uses_the_backing_type_unless_the_enum_supplies_its_own_reader() {
    let base = "struct Enum; def value : Int; end; end\n";
    for (model, ty) in [
        ("enum Mode; On; Off; end", "Int32"),
        ("enum Mode : UInt8; On; Off; end", "UInt8"),
        ("enum Mode : UInt8; On; def value; true; end; end", "Bool"),
        (
            "enum Mode; On; end\nenum Mode; def value; 'x'; end; end",
            "Char",
        ),
    ] {
        let model = format!("{base}{model}");
        let h = query(&model, "raw = Mode::On.value\nr¦aw", "hover");
        assert_eq!(h["contents"]["value"], format!("raw : {ty}"), "{model}");
    }
}
