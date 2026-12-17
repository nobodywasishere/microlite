//! Call diagnostics, inference and navigation share the same overload set.
use microlite::Server;
use serde_json::{Value, json};

fn query(lib: &str, source: &str, method: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///lib.cr","text":lib
    }}));
    let (before, after) = source.split_once('¦').unwrap();
    let uri = "file:///main.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}")
        }}}),
    );
    let reply = server
        .request(json!({"id":1,"method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":uri},"position":{
                "line":1,"character":before.encode_utf16().count()
            }}
        }))
        .unwrap();
    reply["result"].clone()
}

fn check_target(lib: &str, source: &str, expected: Option<u64>) {
    if expected.is_some() {
        assert_eq!(
            query(lib, source, "diagnostic")["items"],
            json!([]),
            "{source}"
        );
    }
    let result = query(lib, source, "definition");
    let lines: Vec<_> = result
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    assert_eq!(
        lines,
        expected.into_iter().collect::<Vec<_>>(),
        "{source}: {result}"
    );
}

#[test]
fn metaclasses_inherit_distinct_overloads_from_implicit_superclasses() {
    let lib = "class Array(T); end
def Object.from_json(string_or_io : String | IO); end
def Object.from_json(string_or_io : String | IO, root : String); end
def Array.from_json(string_or_io, &) : Nil; end";
    for (call, line) in [
        ("Array(Int32).from_¦json(\"[]\")", 1),
        ("Array(Int32).from_¦json(\"{}\", root: \"items\")", 2),
        ("Array(Int32).from_¦json(\"[]\") { |item| item }", 3),
    ] {
        check_target(lib, call, Some(line));
    }
}

#[test]
fn metaclasses_observe_reference_value_and_explicit_parents_but_not_includes() {
    let lib = "def Reference.side; end
def Value.side; end
def Object.shared; end
module M; def self.mixin; end; end
class Base; include M; end
class Child < Base; end
struct Point; end
class Other; def self.shared; end; end";
    for (call, line) in [
        ("Child.si¦de", Some(0)),
        ("Point.si¦de", Some(1)),
        ("Base.sha¦red", Some(2)),
        ("Point.sha¦red", Some(2)),
        ("Other.sha¦red", Some(7)),
        ("Child.mix¦in", None),
        ("M.sh¦ared", None),
        ("Point.new.sh¦ared", None),
    ] {
        check_target(lib, call, line);
    }
}

#[test]
fn implicit_yields_in_method_handlers_select_the_block_overload() {
    for body in [
        "raise \"x\"; rescue; yield 1",
        "1; rescue IO::Error; 0; rescue; yield 1",
        "1; rescue; 0; else; yield 1",
        "1; ensure; yield 1",
        "1; rescue; n = 1; yield n",
        "1; ensure; n = 1; yield n",
        "rescue; yield 1",
        "ensure; yield 1",
    ] {
        let lib = format!("def handle; :plain; end\ndef handle; {body}; end");
        check_target(&lib, "han¦dle()", Some(0));
        check_target(&lib, "han¦dle { |v| v }", Some(1));
        assert_eq!(
            query(&lib, "handle { |v| ¦v }", "hover")["contents"]["value"],
            "v : Int32",
            "{body}"
        );
    }
}

#[test]
fn handler_yields_contribute_to_the_same_input_union_as_the_body() {
    let lib = r#"def handle
  yield 1
rescue
  yield "oops"
else
  yield true
ensure
  yield :done
end"#;
    assert_eq!(
        query(lib, "handle { |v| ¦v }", "hover")["contents"]["value"],
        "v : Bool | Int32 | String | Symbol"
    );
}

#[test]
fn no_argument_yields_and_quoted_keywords_are_distinct() {
    let lib = "def handle; 0; rescue; \"yield\"; end\ndef handle; ensure; yield; end";
    check_target(lib, "han¦dle()", Some(0));
    check_target(lib, "han¦dle { 1 }", Some(1));
}

#[test]
fn extend_uses_module_instance_methods_across_reopenings_and_subclasses() {
    let lib = r#"module Engine
  module Common
    def inspect_path : Path; end
  end
  module Loader
    include Common
    def load_file(path : String); end
    def self.singleton; end
  end
  class Base; end
  class Base; extend Loader; end
  class Child < Base; end
end
class Path; def parent; end; end"#;
    for (call, line) in [
        ("Engine::Base.load_¦file(\"data\")", Some(6)),
        ("Engine::Child.load_¦file(\"data\")", Some(6)),
        ("Engine::Child.inspec¦t_path", Some(2)),
        ("Engine::Child.inspect_path.par¦ent", Some(13)),
        (
            "class Engine::Child; def self.test; inspec¦t_path; end; end",
            Some(2),
        ),
        ("Engine::Child.sing¦leton", None),
        ("Engine::Child.new.inspec¦t_path", None),
        ("Engine::Loader.load_¦file", None),
    ] {
        check_target(lib, call, line);
    }
    let items = query(lib, "Engine::Child.inspe¦", "completion");
    assert_eq!(items[0]["label"], "inspect_path", "{items}");
}

#[test]
fn extension_precedence_uses_the_latest_module_before_the_parent() {
    let lib = "module A; def mark; end; end
module B; def mark; end; end
class Parent; def self.mark; end; end
class Child < Parent; extend A; extend B; end
class Leaf < Child; def self.mark; end; end
module Factory; include B; extend self; end";
    check_target(lib, "Child.ma¦rk", Some(1));
    check_target(lib, "Leaf.ma¦rk", Some(4));
    check_target(lib, "Factory.ma¦rk", Some(1));
    check_target(lib, "class Child; def self.mark; su¦per; end; end", Some(1));
}

#[test]
fn metaclasses_fall_back_to_the_instance_side_of_class() {
    let lib = "class Class
  def name : String; end
  def cast(other) : self; end
  def self.unrelated; end
end
class Box; def open; end; end
class Child < Box; def self.name; end; end
module Group; end
lib External; end
class Value; def value_method; end; end
class String; def size; end; end";
    for (call, line) in [
        ("Box.na¦me", Some(1)),
        ("Box.name.si¦ze", Some(10)),
        ("Box.ca¦st(Box.new)", Some(2)),
        ("Box.cast(Box.new).op¦en", Some(5)),
        ("Child.na¦me", Some(6)),
        ("Group.na¦me", Some(1)),
        ("Box.value_me¦thod", Some(9)),
        ("Box.unrel¦ated", None),
        ("Box.new.na¦me", None),
        ("External.na¦me", None),
        ("Unknown.na¦me", None),
    ] {
        check_target(lib, call, line);
    }
    assert_eq!(query(lib, "Box.na¦", "completion")[0]["label"], "name");
}

#[test]
fn generic_extensions_bind_independently_of_instance_includes() {
    let lib = "module Build(T); def sample : T; end; end
class Maker; extend Build(String); include Build(Int32); end
class Child < Maker; end
class String; def size; end; end
struct Int32; def abs; end; end";
    check_target(lib, "Child.sample.si¦ze", Some(3));
    check_target(lib, "Child.new.sample.ab¦s", Some(4));
}

#[test]
fn explicit_root_extension_wins_over_shadowed_namespace() {
    let lib = "abstract class Base
  module Tools; def build(data : String); end; end
end
module Host
  module Base::Tools; def build(other); end; end
end
class Host::Base::Child < ::Base
  extend ::Base::Tools
end";
    check_target(lib, "::Host::Base::Child.bu¦ild(\"data\")", Some(1));
}

#[test]
fn expanded_reopenings_supply_ancestors_without_duplicating_the_type() {
    let lib = "class Parent; def pour; end; end
class Child; end
{% if true %}class Child < Parent; end{% end %}";
    check_target(lib, "Child.new.po¦ur", Some(0));
    check_target(lib, "Chi¦ld.new", Some(1));
}

#[test]
fn expansions_can_mix_modules_into_existing_declarations() {
    for header in [
        "class Child; {% if true %}include Instance; extend Factory{% end %}; end",
        "class Child; end\n{% if true %}class Child; include Instance; extend Factory; end{% end %}",
    ] {
        let lib = format!(
            "module Instance; def pour; end; end\nmodule Factory; def build; end; end\n{header}"
        );
        check_target(&lib, "Child.bu¦ild", Some(1));
        check_target(&lib, "Child.new.po¦ur", Some(0));
        check_target(&lib, "Child.po¦ur", None);
        check_target(&lib, "Child.new.bu¦ild", None);
    }
}
