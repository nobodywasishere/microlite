use microlite::Server;
use serde_json::json;

const LIB: &str = r#"module Indexable(T)
  def [](index : Int); fetch(index) { raise "missing" }; end
  def []?(index : Int); fetch(index, nil); end
  def fetch(index : Int, &); end
  def fetch(index, default); end
  def each(& : T ->); end
end
class Array(T)
  include Indexable(T)
  def [](range : Range) : Array(T); end
  def map(& : T -> U) : Array(U) forall U; end
end
class Hash(K, V)
  def [](key); end
  def []?(key); end
  def fetch(key, default); end
  def fetch(key, &); end
  def each(& : {K, V} ->); end
end
class Shelf(Item)
  def get : Item?; end
  def transform(& : Item -> Output) : {Item, Output?} forall Output; end
end
class Book
  getter code : Int32
  getter pages : Int32
  getter author : Person
end
class Photo
  getter code : String
  getter author : Organization
end
class Person
  getter id : Symbol
end
class Organization
  getter id : Int32?
end
"#;

// Use the same declarations from a closed file for hover and type hints.
fn check(expr: &str, ty: &str) {
    check_label(expr, ty, &format!(": {ty}"));
}

fn check_label(expr: &str, ty: &str, label: &str) {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":LIB}}));
    let uri = "file:///demo.cr";
    let text = format!(
        r#"require "./lib"
def read(flag : Bool, items : Array(Book | Photo), rows : Array(Int32) | Array(String))
  result = {expr}
  result
end
"#
    );
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":text
        }}}),
    );
    let reply = server.request(json!({"id":1,"method":"textDocument/hover","params":{
        "textDocument":{"uri":uri},"position":{"line":3 + expr.matches('\n').count(),"character":3}
    }})).unwrap();
    assert_eq!(
        reply["result"]["contents"]["value"],
        format!("result : {ty}"),
        "{expr}\n{reply}"
    );
    let hints = server.request(json!({"id":2,"method":"textDocument/inlayHint","params":{
        "textDocument":{"uri":uri},"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":9}}
    }})).unwrap();
    assert_eq!(hints["result"][0]["label"], label, "{expr}\n{hints}");
}

#[test]
fn mixed_elements_preserve_nil_generic_boundaries_and_index_types() {
    check_label("[] of String | Int32", "Array(Int32 | String)", ":");
    for (expr, ty) in [
        (r#"[1, "two", 1][0]"#, "Int32 | String"),
        (r#"[1, "two", nil][0]?"#, "Int32 | String | Nil"),
        (r#"[1, "two"][0..1]"#, "Array(Int32 | String)"),
        (r#"[1, "two"].fetch(10, false)"#, "Bool | Int32 | String"),
        (
            r#"[1, "two"].fetch(10) { :missing }"#,
            "Int32 | String | Symbol",
        ),
        (r#"[[1], ["two"]]"#, "Array(Array(Int32) | Array(String))"),
        (
            r#"[[1, "two"], [3, "four"]]"#,
            "Array(Array(Int32 | String))",
        ),
        ("items[0]?", "Book | Photo | Nil"),
        ("rows[0]", "Int32 | String"),
        ("rows[0..2]", "Array(Int32) | Array(String)"),
    ] {
        check(expr, ty);
    }
}

#[test]
fn hash_lookups_keep_keys_values_and_fallbacks_separate() {
    check_label(
        "{} of Symbol | String => Int32 | Bool",
        "Hash(String | Symbol, Bool | Int32)",
        ":",
    );
    for (expr, ty) in [
        (r#"{1 => true, "b" => :ok}[1]"#, "Bool | Symbol"),
        (r#"{1 => true, "b" => :ok}[1]?"#, "Bool | Symbol | Nil"),
        (
            r#"{1 => true, "b" => :ok}.fetch(2, false)"#,
            "Bool | Symbol",
        ),
        (
            r#"{1 => true, "b" => :ok}.fetch(2) { "other" }"#,
            "Bool | String | Symbol",
        ),
    ] {
        check(expr, ty);
    }
}

#[test]
fn yielded_tuples_and_generic_block_results_preserve_each_slot() {
    for (expr, ty) in [
        ("items.map(&.code)", "Array(Int32 | String)"),
        ("items.map(&.author.id)", "Array(Int32 | Symbol | Nil)"),
        ("items.map { |item| item.code }", "Array(Int32 | String)"),
        ("items.map { |item| item }", "Array(Book | Photo)"),
        (
            r#"[{1, :ok}, {"two", false}].map { |k, v| {k, v} }"#,
            "Array({Int32 | String, Bool | Symbol})",
        ),
        ("Shelf(Int32 | String).new.get", "Int32 | String | Nil"),
        (
            "Shelf(Book | Photo).new.transform(&.code)",
            "{Book | Photo, Int32 | String | Nil}",
        ),
    ] {
        check(expr, ty);
    }
}

#[test]
fn partial_types_keep_known_members_and_outer_shape() {
    for (expr, ty) in [
        ("items.map(&.pages)", "Array(~Int32)"),
        ("items.map { |i| i.pages }", "Array(~Int32)"),
        ("[unknown]", "Array(_)"),
        (
            "[{1, :ok}, unknown].map { |k, v| {k, v} }",
            "Array({~Int32, ~Symbol})",
        ),
        (
            "begin\n k, v = flag ? {1, :ok} : unknown\n {k, v}\nend",
            "{~Int32, ~Symbol}",
        ),
        ("[{1, :ok}, {true, :no}].map { |_, v| v }", "Array(Symbol)"),
        ("[unknown, true, missing]", "Array(~Bool)"),
        ("[unknown, 1, nil][0]", "~Int32?"),
        ("[1, 2].fetch(5, unknown)", "~Int32"),
        ("{1 => unknown}", "Hash(Int32, _)"),
        ("{1 => unknown, missing => true}", "Hash(~Int32, ~Bool)"),
        ("{1 => unknown, missing => true}[1]?", "~Bool?"),
        (
            "items.map { |v| flag ? v.code : unknown }",
            "Array(~(Int32 | String))",
        ),
    ] {
        check(expr, ty);
    }
}
