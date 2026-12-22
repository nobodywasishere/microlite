//! Public LSP requests on both sides of a contract. Verify source locations,
//! not just counts, since unrelated owners often have identical method names.
use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/src/main.cr";
fn open(s: &mut Server, uri: &str, src: &str) {
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":src,"version":1}}}));
}
fn add(s: &mut Server, uri: &str, src: &str) {
    s.index_source(uri, Some(src), None);
}
fn query(s: &mut Server, uri: &str, line: usize, character: usize) -> Vec<Value> {
    let res=s.request(json!({"id":2,"method":"textDocument/implementation","params":{"textDocument":{"uri":uri},"position":{"line":line,"character":character}}})).unwrap();
    assert!(res.get("error").is_none(), "{res}");
    res["result"].as_array().unwrap().clone()
}
fn check(marked: &str, expected: &[(usize, &str)]) {
    let (before, after) = marked.split_once('¦').unwrap();
    let src = format!("{before}{after}");
    let mut s = Server::default();
    open(&mut s, MAIN, &src);
    let hits = query(
        &mut s,
        MAIN,
        before.matches('\n').count(),
        before.rsplit('\n').next().unwrap().encode_utf16().count(),
    );
    let actual: Vec<_> = hits
        .iter()
        .map(|hit| {
            assert_eq!(hit["uri"], MAIN);
            let r = &hit["range"];
            assert_eq!(r["start"]["line"], r["end"]["line"]);
            let row = r["start"]["line"].as_u64().unwrap() as usize;
            let line = src.lines().nth(row).unwrap();
            let utf16: Vec<_> = line.encode_utf16().collect();
            let lo = r["start"]["character"].as_u64().unwrap() as usize;
            let hi = r["end"]["character"].as_u64().unwrap() as usize;
            (row, String::from_utf16(&utf16[lo..hi]).unwrap())
        })
        .collect();
    assert_eq!(
        actual,
        expected
            .iter()
            .map(|(line, name)| (*line, name.to_string()))
            .collect::<Vec<_>>(),
        "{marked}\n{hits:?}"
    );
}
const ANIMALS: &str = "abstract class Animal
  abstract def speak : String
end
private abstract class Mammal < Animal; end
class Dog < Mammal
  def speak; \"woof\"; end
end
class Puppy < Dog; end
class Cat < Animal
  def speak; \"meow\"; end
end
class Other
  def speak; \"unrelated\"; end
end
class Cat; end
";

#[test]
fn advertises_implementation_and_rejects_invalid_positions() {
    let mut s = Server::default();
    let caps = s
        .request(json!({"id":1,"method":"initialize","params":{}}))
        .unwrap();
    assert_eq!(
        caps["result"]["capabilities"]["implementationProvider"],
        true
    );
    open(&mut s, MAIN, "🌙");
    for (row, col) in [(1, 0), (0, 1)] {
        let response=s.request(json!({"id":2,"method":"textDocument/implementation","params":{"textDocument":{"uri":MAIN},"position":{"line":row,"character":col}}})).unwrap();
        assert_eq!(response["error"]["code"], -32602);
    }
}

#[test]
fn transitive_subtypes_skip_abstract_intermediates_aliases_and_reopenings() {
    let expected = &[(4, "Dog"), (7, "Puppy"), (8, "Cat")];
    check(&ANIMALS.replacen("Animal", "Ani¦mal", 1), expected);
    check(
        &format!("{ANIMALS}alias Creature = Animal\ndef ask(a : Crea¦ture); end"),
        expected,
    );
    check(&format!("{ANIMALS}def ask(a : Anima¦l); end"), expected);
    check(&ANIMALS.replacen("Dog", "D¦og", 1), &[(7, "Puppy")]);
}

#[test]
fn abstract_declarations_and_calls_find_bodies_once_each() {
    let expected = &[(5, "speak"), (9, "speak")];
    check(&ANIMALS.replacen("speak", "spe¦ak", 1), expected);
    for ty in ["Animal", "Dog | Cat", "Animal | Cat", "Animal?"] {
        check(
            &format!("{ANIMALS}def greet(a : {ty}); a.sp¦eak; end"),
            expected,
        );
    }
    check(
        &format!("{ANIMALS}def greet(a : Animal); if a.is_a?(Dog); a.sp¦eak; end; end"),
        &[(5, "speak")],
    );
    check(
        &format!("{ANIMALS}def greet(a : Animal); a.sp¦eak(1); end"),
        &[],
    );
}

#[test]
fn transitive_includes_and_inherited_methods_obey_scope() {
    let src = "module Net
  module Reader
    abstract def read
  end
  module Wrapped; include Reader; end
  class Base; def read; 1; end; end
  class Socket < Base
    include Wrapped
  end
  class Proxy < Socket; end
end
module Reader; end
struct File; include Reader; def read; 2; end; end
struct Port; end
struct Port; include Net::Reader; def read; 3; end; end\n";
    check(
        &src.replacen("Reader", "Re¦ader", 1),
        &[(6, "Socket"), (9, "Proxy"), (13, "Port")],
    );
    for text in [
        src.replacen("def read", "def re¦ad", 1),
        format!("{src}def f(x : Net::Reader); x.rea¦d; end"),
    ] {
        check(&text, &[(5, "read"), (14, "read")]);
    }
}

#[test]
fn virtual_calls_include_the_base_body_but_declarations_only_find_overrides() {
    let src = "class Base
  def ping; 1; end
  def self.ping; true; end
end
class A < Base; end
class B < Base
  def ping; super; end
  def self.ping; false; end
end
class C < B; end\n";
    check(&src.replacen("def ping", "def pi¦ng", 1), &[(6, "ping")]);
    check(
        &src.replacen("def self.ping", "def self.pi¦ng", 1),
        &[(7, "ping")],
    );
    check(
        &format!("{src}def f(x : Base); x.pin¦g; end"),
        &[(1, "ping"), (6, "ping")],
    );
    check(&src.replace("super", "su¦per"), &[(1, "ping")]);
}

#[test]
fn dispatch_checks_restrictions_labels_blocks_defaults_and_visibility_per_child() {
    let src = "abstract class Store
  abstract def get(key : String)
  abstract def get(key : Int32)
end
class Map < Store
  def get(key : String); key; end
  def get(key : Int32); key; end
  def get(key : String, &); yield; end
  private def get(key : Bool); end
end
class Cache < Store
  def get(key, count = 1); end
end\n";
    let call = |args: &str| format!("{src}def run(cache : Store); cache.g¦et{args}; end");
    check(&call("(1)"), &[(6, "get"), (11, "get")]);
    check(&call("(key: \"x\")"), &[(5, "get"), (11, "get")]);
    check(&call("(true)"), &[(11, "get")]);
    check(&call("(\"x\") { }"), &[(7, "get")]);
    check(&call("(other: 1)"), &[]);
    check(&call("()"), &[]);
}

#[test]
fn no_name_only_fallback_in_non_code_or_unresolved_calls() {
    for text in [
        "# a.spe¦ak",
        "\"Animal.sp¦eak\"",
        "unknown.spe¦ak",
        "def f(speak); spe¦ak; end",
        "f(spea¦k: 1)",
        "def f(a : Absent); a.spe¦ak; end",
    ] {
        check(&format!("{ANIMALS}{text}"), &[]);
    }
}

#[test]
fn unsaved_overrides_win_over_disk_and_unrelated_files_stay_hidden() {
    let mut s = Server::default();
    let uri = "file:///app/src/child.cr";
    let other = "file:///app/src/wrong.cr";
    let code = "class Dog < Animal; def speak; end; end";
    add(&mut s, uri, code);
    add(&mut s, other, code);
    open(
        &mut s,
        MAIN,
        "abstract class Animal; abstract def speak; end\nrequire \"./child\"",
    );
    let ask = |s: &mut Server| query(s, MAIN, 0, 36);
    let hits = ask(&mut s);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["uri"], uri);
    open(&mut s, uri, "class Dog < Animal; end");
    assert!(ask(&mut s).is_empty());
    s.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":format!("# 🐕\r\n{code}")}]}}));
    assert_eq!(ask(&mut s)[0]["range"]["start"]["line"], 1);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    assert_eq!(ask(&mut s), hits);
}

#[test]
fn specialize_implementors_across_generic_superclasses_and_includes() {
    for (decl, edge) in [("abstract class", "<"), ("module", "; include")] {
        let src = format!(
            "{decl} Reader(T)
  abstract def read : T
  abstract def put(value : T)
end
class Text {edge} Reader(String)
  def read; end
  def put(value : String); end
end
class Number {edge} Reader(Int32)
  def read; end
  def put(value : Int32); end
end
abstract class Layer(V) {edge} Reader(V); end
class Wrapper(U) < Layer(U)
  def read; end
  def put(value : U); end
end
class Multi(U) < Layer(Array(U))
  def read; end
  def put(value : Array(U)); end
end\n"
        );
        check(
            &format!("{src}def f(x : Rea¦der(String)); end"),
            &[(4, "Text"), (13, "Wrapper")],
        );
        check(
            &format!("{src}def f(x : Reader(Int32)); x.re¦ad; end"),
            &[(9, "read"), (14, "read")],
        );
        check(
            &format!("{src}def f(x : Reader(Array(Int32))); x.re¦ad; end"),
            &[(14, "read"), (18, "read")],
        );
        check(
            &format!("{src}def f(x : Reader(Int32)); x.p¦ut(1); end"),
            &[(10, "put"), (15, "put")],
        );
        check(
            &format!("{src}def f(x : Reader(Int32)); x.p¦ut(true); end"),
            &[],
        );
        check(
            &src.replacen("def put", "def p¦ut", 1),
            &[(6, "put"), (10, "put"), (15, "put"), (19, "put")],
        );
    }
}

#[test]
fn declarations_match_the_contract_including_optional_arguments_and_keywords() {
    let src = "abstract class Sink
  abstract def se¦nd(value : Int32, *, sync : Bool)
end
class Direct < Sink
  def send(value : Int32, *, sync : Bool); end
  def send(value : Int32, *, async : Bool); end
  def send(value : String, *, sync : Bool); end
  def send(value : Int32, *, sync : Bool, &); end
end
class Broad < Sink
  def send(item : Int, count = 1, *, sync = true); end
end
class Variable < Sink
  def send(*args, **opts); end
end
class Required < Sink
  def send(value : Int32, other, *, sync : Bool); end
end";
    check(src, &[(4, "send"), (10, "send"), (13, "send")]);
}

#[test]
fn super_and_explicit_metaclass_calls_are_static() {
    let src = "abstract class Base
  def self.run; end
  def go; end
end
class Child < Base
  def self.run; end
  def go; super; end
end\n";
    check(&format!("{src}Base.r¦un"), &[(1, "run")]);
    check(&src.replace("super", "su¦per"), &[(2, "go")]);
    check(
        &format!("{src}def f(klass : Base.class); klass.r¦un; end"),
        &[(1, "run"), (5, "run")],
    );
}

#[test]
fn generated_overrides_point_to_the_source_invocation_in_utf16() {
    let source = r#"macro implement(name)
  def {{ name.id }}; 1; end
end
abstract class Shape
  abstract def size : Int32
end
class Box < Shape
  getter size : Int32
end
class Circle < Shape
  "🔵"; implement :size
end
class Wheel < Circle; end
"#;
    let expected = &[(7, "size"), (10, "implement")];
    check(&source.replacen("def size", "def s¦ize", 1), expected);
    for restriction in [" : Shape", ""] {
        check(
            &format!("{source}def f(s{restriction}); s.s¦ize; end"),
            expected,
        );
    }
}

#[test]
fn shared_contract_follows_the_selected_entrypoint_and_flags() {
    let mut s = Server::default();
    let base = "file:///app/src/base.cr";
    let other = "file:///app/src/other.cr";
    s.request(
        json!({"id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app",
        "microlite":{"entrypoints":[
            {"name":"app","path":"src/main.cr","flags":["preview"]},
            {"name":"cli","path":"src/other.cr"}
        ]}}]}}),
    );
    open(
        &mut s,
        base,
        "abstract class Shape\n  abstract def draw\nend\n",
    );
    add(
        &mut s,
        MAIN,
        r#"require "./base"
{% if flag?(:preview) %}
class Box < Shape; def draw; end; end
{% else %}
class Wrong < Shape; def draw; end; end
{% end %}"#,
    );
    add(
        &mut s,
        other,
        "require \"./base\"\nclass Circle < Shape; def draw; end; end",
    );
    for (target, uri, line) in [("app", MAIN, 2), ("cli", other, 1), ("app", MAIN, 2)] {
        s.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app","name":target}}));
        for (row, col) in [(0, 16), (1, 16)] {
            let hits = query(&mut s, base, row, col);
            assert_eq!(hits.len(), 1, "{target} {hits:?}");
            assert_eq!(hits[0]["uri"], uri);
            assert_eq!(hits[0]["range"]["start"]["line"], line);
        }
    }
}

#[test]
fn template_combines_renderers_and_ignores_markup_and_comments() {
    let mut s = Server::default();
    let view = "file:///app/views/item.ecr";
    s.request(
        json!({"id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}),
    );
    add(
        &mut s,
        MAIN,
        r#"class A; def label; end; end
class B; def label; end; end
class C; def label; end; end
def first(item : A); ECR.render("views/item.ecr"); end
def second(item : A | B); ECR.render("views/item.ecr"); end"#,
    );
    open(
        &mut s,
        view,
        "item.label\n<%# item.label %>\n<%= item.label %>",
    );
    assert!(query(&mut s, view, 0, 7).is_empty());
    assert!(query(&mut s, view, 1, 11).is_empty());
    let hits = query(&mut s, view, 2, 11);
    assert_eq!(hits.len(), 2, "{hits:?}");
    let mut lines: Vec<_> = hits
        .iter()
        .map(|hit| {
            assert_eq!(hit["uri"], MAIN);
            hit["range"]["start"]["line"].as_u64().unwrap()
        })
        .collect();
    lines.sort();
    assert_eq!(lines, [0, 1]);
    s.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":view,"version":2},"contentChanges":[{"text":"💎 <%= C.new.label %>"}]}}));
    let hits = query(&mut s, view, 0, 15);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["range"]["start"]["line"], 2);
}

#[test]
fn a_tuple_implements_an_interface_with_any_element_type() {
    let source = "module Each(T)
  abstract def each
end
struct Tuple
  include Each(Union(*T))
  def each; end
end
struct Letters
  include Each(Char)
  def each; end
end
def show(items : Each(String))
  items.ea¦ch
end";
    check(source, &[(5, "each")]);
}
