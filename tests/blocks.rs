use serde_json::{Value, json};
use uvite::Server;

const LIB: &str = r#"class Person
  def greet : String; "hello"; end
end
module Source
  class Row
    def id : Int32; 1; end
  end
  def self.scan(&block : Row, Hash(String, Row) ->) ; end
end
module Indexable(T)
  def each(& : T ->); end
end
class Array(T)
  include Indexable(T)
  def map(& : T -> U) forall U; end
end
module Enumerable(T)
  abstract def each(& : T ->)
end
class Hash(K, V)
  include Enumerable({K, V})
  def each(& : {K, V} ->); end
end
"#;

fn query(method: &str, marked: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"uvite/file","params":{
        "uri":"file:///lib.cr", "text": LIB
    }}));
    let uri = "file:///client.cr";
    let text = format!("require \"./lib\"\n{marked}\n");
    let (before, after) = text.split_once('¦').unwrap();
    let pos = json!({
        "line": before.matches('\n').count(),
        "character": before.rsplit('\n').next().unwrap().encode_utf16().count()
    });
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{before}{after}")
        }}}),
    );
    let reply = server
        .request(json!({"id":1, "method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":uri},"position":pos}
        }))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn hover(source: &str, expected: &str) {
    let value = query("hover", source);
    assert_eq!(value["contents"]["value"], expected, "{source}\n{value}");
}

#[test]
fn declared_yields_resolve_in_the_defining_namespace_and_keep_lexical_bindings() {
    hover(
        "Source.scan do |row, table|\n  ro¦w\nend",
        "row : Source::Row",
    );
    hover(
        "Source.scan { |_, table| ta¦ble }",
        "table : Hash(String, Source::Row)",
    );
    let location = query("definition", "Source.scan { |row| row.i¦d }");
    assert_eq!(location[0]["uri"], "file:///lib.cr");
    assert_eq!(
        location[0]["range"]["start"],
        json!({"line":5,"character":8})
    );
    let items = query("completion", "Source.scan do |row|\n  row.¦\nend");
    assert!(
        items.as_array().unwrap().iter().any(|i| i["label"] == "id"),
        "{items}"
    );
    hover(
        "Source.scan { |row| [Person.new].each { |row| row.gr¦eet } }",
        "def greet : String",
    );
    hover(
        "Source.scan { |row| [Person.new].each { |user| row.i¦d } }",
        "def id : Int32",
    );
}

#[test]
fn generic_inputs_substitute_receiver_arguments_and_unpack_yielded_tuples() {
    for expr in [
        "Array(Person).new.each { |p| p.gr¦eet }",
        "def demo(rows : Array(Person))\n rows.map { |p| p.gr¦eet }\nend",
        "def demo(rows : Hash(String, Person))\n rows.each { |_, p| p.gr¦eet }\nend",
        "def demo(rows : Array(Hash(String, Person)))\n rows.each { |row| row.each { |k, p| p.gr¦eet } }\nend",
        "class Inbox(Entry)\n def read(& : Entry ->); end\nend\nInbox(Person).new.read { |p| p.gr¦eet }",
        "rows = [] of Person\nrows.each { |p| p.gr¦eet }",
        "rows = [Person.new, Person.new]\nrows.map { |p| p.gr¦eet }",
        "rows = {} of String => Person\nrows.each { |k, p| p.gr¦eet }",
        r#"{"person" => Person.new}.each { |k, p| p.gr¦eet }"#,
    ] {
        hover(expr, "def greet : String");
    }
    hover(
        "struct Int32\n def times(&block : self ->); end\nend\n3.times { |n| ¦n }",
        "n : Int32",
    );
    for expr in [
        "[Person.new, true].each { |p| p.gr¦eet }",
        "def demo(rows : Array)\n rows.each { |p| p.gr¦eet }\nend",
        "Array(Person).new.each { |_, p| p.gr¦eet }",
    ] {
        assert!(query("hover", expr).is_null(), "{expr}");
    }
}

#[test]
fn overloads_must_agree_after_argument_and_block_matching() {
    let defs = "def load(x : String, & : Person ->); end\ndef load(x : Char, & : Int32 ->); end\ndef load(x : String); end\n";
    hover(
        &format!("{defs}load(\"id\") {{ |person| p¦erson }}"),
        "person : Person",
    );
    hover(&format!("{defs}load('i') {{ |n| ¦n }}"), "n : Int32");
    assert!(
        query(
            "hover",
            &format!("{defs}load(unknown) {{ |record| rec¦ord }}")
        )
        .is_null()
    );
}

#[test]
fn untyped_library_builders_require_the_receiver_and_nested_builder() {
    for owner in ["String", "JSON"] {
        let def = format!("module {owner}\n def self.build(&); end\nend\n");
        let call = format!("{owner}.build do |writer|\n wr¦iter\nend");
        assert!(query("hover", &format!("{def}{call}")).is_null());
        hover(
            &format!("{def}class {owner}::Builder; end\n{call}"),
            &format!("writer : {owner}::Builder"),
        );
    }
    assert!(
        query(
            "hover",
            "class Other\n class Builder; end\n def self.build(&); end\nend\nOther.build { |u| ¦u }"
        )
        .is_null()
    );
}

#[test]
fn a_single_block_parameter_keeps_the_instantiated_tuple() {
    hover(
        "def f(h : Hash(String, Person))\n h.each { |pair| pa¦ir }\nend",
        "pair : {String, Person}",
    );
    hover(
        "def f(h : Hash(String, Array(Person)))\n h.each { |pair| pa¦ir }\nend",
        "pair : {String, Array(Person)}",
    );
}

#[test]
fn method_variables_in_yields_come_from_the_mapped_arguments() {
    let library = r#"class U
  def greet : Bool; false; end
end
class Array(T)
  def each_with_object(obj : U, & : T, U ->) : U forall U; end
  def combine(a : U, b : U, & : U ->) forall U; end
end
xs = [1, 2]
"#;
    hover(
        &format!("{library}xs.each_with_object(Person.new) {{ |_, obj| obj.gr¦eet }}"),
        "def greet : String",
    );
    hover(
        &format!("{library}xs.each_with_object(obj: \"hi\") {{ |_, obj| o¦bj }}"),
        "obj : String",
    );
    for args in ["Person.new, false", "Person.new, unknown"] {
        let source = format!("{library}xs.combine({args}) {{ |p| p.gr¦eet }}");
        assert!(query("hover", &source).is_null(), "{source}");
    }
}

#[test]
fn shorthand_navigation_starts_at_the_first_yield_and_follows_chained_readers() {
    let prefix = "class Person\n getter row : Source::Row\n private def secret; end\nend\ndef greet : Bool; false; end\nrows = [Person.new]\n";
    for expr in ["rows.map(&.gr¦eet)", "rows.each &.gr¦eet"] {
        let source = format!("{prefix}{expr}");
        hover(&source, "def greet : String");
        let result = query("definition", &source);
        assert_eq!(result.as_array().unwrap().len(), 1);
        assert_eq!(result[0]["uri"], "file:///lib.cr");
        assert_eq!(result[0]["range"]["start"]["line"], 1);
    }
    hover(&format!("{prefix}rows.map(&.row.i¦d)"), "def id : Int32");
    hover("Source.scan(&.i¦d)", "def id : Int32");
    for expr in [
        "rows.map(&.se¦cret)",
        "rows.map(&.unknown.gr¦eet)",
        "unknown.map(&.gr¦eet)",
    ] {
        assert_eq!(query("definition", &format!("{prefix}{expr}")), json!([]));
    }
}

#[test]
fn untyped_yields_follow_receivers_literals_fields_and_named_call_arguments() {
    let defs = "class Person\n getter count : Int32\n def pass(&); yield self; end\n def data(label, &); yield label, @count; end\nend\n";
    hover(
        &format!("{defs}Person.new.pass {{ |p| p.gr¦eet }}"),
        "def greet : String",
    );
    hover(
        &format!("{defs}Person.new.pass(&.gr¦eet)"),
        "def greet : String",
    );
    hover(
        &format!("{defs}Person.new.data(label: \"hey\") {{ |v, n| ¦v }}"),
        "v : String",
    );
    hover(
        &format!("{defs}Person.new.data(:hi) {{ |v, n| ¦n }}"),
        "n : Int32",
    );
    hover(
        "def twice; yield 1; yield \"two\"; end\ntwice { |value| va¦lue }",
        "value : Int32 | String",
    );
    hover(
        "def twice; yield 1; yield unknown; end\ntwice { |value| va¦lue }",
        "value : Int32 | ?",
    );
}

#[test]
fn a_non_yielding_overload_does_not_add_an_unknown_block_input() {
    let defs = "class Person\n def pass(&); yield self; end\nend\nstruct Nil\n def pass(&block); self; end\nend\ndef read(p : Person?)\n";
    hover(
        &format!("{defs}p.pass {{ |item| ite¦m }}\nend"),
        "item : Person",
    );
    hover(
        &format!("{defs}p.pass(&.gr¦eet)\nend"),
        "def greet : String",
    );
    let unknown = defs.replace(
        "def pass(&block); self",
        "def pass(&block); block.call(missing)",
    );
    hover(
        &format!("{unknown}p.pass {{ |item| ite¦m }}\nend"),
        "item : Person | ?",
    );
}

#[test]
fn class_receiver_and_inferred_yield_forward_into_an_untyped_class_method() {
    hover(
        "class Person\n def pass(&); yield self; end\n def show\n pass { |obj| self.class.format(obj) }\n end\n def self.format(row)\n ro¦w\n end\nend",
        "row : Person",
    );
}
