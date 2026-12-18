use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class Hash(K, V)
  def [](key); end
  def []?(key); end
  def fetch(key, default); fetch(key) { default }; end
  def fetch(key, &)
    entry = find_entry(key)
    entry ? entry.value : yield key
  end
end
class Entry
end
class Factory
  def initialize(value : String); end
  def self.new(value : Bool) : Int32; 0; end
end
class Box(T)
  def initialize(value : T); end
  def self.new(value : Int, &block : -> T) : String; end
  def self.new(value, *, size) : Bool; end
  def self.new(a, b) : Nil; end
end
class Other(K, V)
  def fetch(key, &); end
end
class String
  def size : Int32; 1; end
end
module Indexable(T)
  def [](index : Int); fetch(index) { raise "bounds" }; end
  def []?(index : Int); fetch(index, nil); end
  def fetch(index, default); fetch(index) { default }; end
  def fetch(index : Int, &)
    return yield index unless valid
    unsafe_fetch(index)
  end
end
class Array(T)
  include Indexable(T)
  def unsafe_fetch(index : Int) : T; end
  def each(& : T ->); end
end
struct Range(B, E)
  def lower : B; end
  def upper : E; end
end
def window; 1...3_i64; end
def take(span : Range(Int32, Int32), label); end
def take(item : Entry, label); end
"#;

fn query(method: &str, expression: &str, probe: &str) -> Value {
    let mut server = Server::default();
    server
        .request(json!({"method":"microlite/file","params":{"uri":"file:///hash.cr","text":LIB}}));
    let uri = "file:///loader.cr";
    let source = format!(
        r#"require "./hash"
class App::Loader
  def initialize
    @cache = Hash(String, Entry).new
  end

  struct Entry
    property source
    def initialize(@source : String); end
  end

  def load(key)
    result = {expression}
    {probe}
  end
end
"#
    );
    let (left, right) = source.split_once('¦').unwrap();
    let pos = json!({"line":left.matches('\n').count(),
        "character":left.rsplit('\n').next().unwrap().encode_utf16().count()});
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("{left}{right}")}
    }}));
    let answer = server
        .request(json!({"id":1,"method":format!("textDocument/{method}"),
        "params":{"textDocument":{"uri":uri},"position":pos}}))
        .unwrap();
    assert!(answer.get("error").is_none(), "{answer}");
    answer["result"].clone()
}

#[test]
fn large_tables_keep_element_types_through_iteration_and_join_the_last_row() {
    let rows = r#"{"key", "value"}, "#.repeat(128);
    let table = format!("[{rows}]");
    for (probe, expected) in [
        ("res¦ult", "result : Array({String, String})"),
        ("result.each do |ke¦y, value|\n end", "key : String"),
        (
            "result.each do |key, value|\n val¦ue\n end",
            "value : String",
        ),
    ] {
        assert_eq!(query("hover", &table, probe)["contents"]["value"], expected);
    }
    let entries = (0..2048)
        .map(|n| format!("{n} => true, "))
        .collect::<String>();
    for (literal, expected) in [
        (
            format!("[{}false]", "1, ".repeat(2048)),
            "Array(Bool | Int32)",
        ),
        (
            format!("{{{entries}:last => 0}}"),
            "Hash(Int32 | Symbol, Bool | Int32)",
        ),
        (format!("[{rows}unknown]"), "Array(~{String, String})"),
    ] {
        assert_eq!(
            query("hover", &literal, "res¦ult")["contents"]["value"],
            format!("result : {expected}")
        );
    }
}

#[test]
fn grouped_block_arguments_keep_their_position_and_nested_shape() {
    let rows = r#"[{true, {"left", 1}}]"#;
    for (pattern, expected) in [
        ("(¦flag, rest)", "flag : Bool"),
        ("(flag, (text, ¦number))", "number : Int32"),
        ("(flag, (¦text, number))", "text : String"),
    ] {
        let probe = format!("result.each do |{pattern}|\n nil\n end");
        assert_eq!(query("hover", rows, &probe)["contents"]["value"], expected);
    }
}

#[test]
fn literal_indexes_select_tuple_slots_with_and_without_field_names() {
    for (expr, expected) in [
        (r#"{name: "a", size: 1}[:size]"#, "Int32"),
        (r#"{name: "a", size: 1}["name"]"#, "String"),
        ("{enabled: true}[:missing]?", "Nil"),
        ("{enabled: true}[key]", "_"),
        ("{1, false}[0]", "Int32"),
        ("{1, false}[-1]", "Bool"),
        ("{1, false}[3]?", "Nil"),
        ("(key ? {v: 1} : {v: true})[:v]", "Bool | Int32"),
    ] {
        assert_eq!(
            query("hover", expr, "¦result")["contents"]["value"],
            format!("result : {expected}"),
            "{expr}"
        );
    }
}

#[test]
fn nested_cache_entry_survives_assignment_and_nonreturning_rescue() {
    let fetch = r#"@cache.fetch(key) do
      data = "🌸#{key}"
      @cache[key] = Entry.new(data) # inserted on a miss
    rescue error : IO::Error | File::Error
      raise LoadError.new(error)
    rescue Other
      raise
    end"#;
    let definition = query("definition", fetch, "result.so¦urce");
    assert_eq!(definition[0]["uri"], "file:///loader.cr");
    assert_eq!(
        definition[0]["range"]["start"],
        json!({"line":7,"character":13})
    );
    let items = query("completion", fetch, "result.¦");
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "source"),
        "{items}"
    );
    assert_eq!(
        query("hover", fetch, "result.source.si¦ze")["contents"]["value"],
        "def size : Int32"
    );
}

#[test]
fn open_arguments_do_not_widen_fixed_initializer_results() {
    let expr = "Entry.new(key)";
    assert_eq!(
        query("hover", expr, "ke¦y")["contents"]["value"],
        "key : ~String"
    );
    for (expr, expected) in [
        (expr, "App::Loader::Entry"),
        ("Entry.new(source: key)", "App::Loader::Entry"),
        (r#"Entry.new(flag ? "ok" : unknown)"#, "App::Loader::Entry"),
        (r#"Entry.new(flag ? "ok" : true)"#, "~App::Loader::Entry"),
        (
            r#"Entry.new(flag ? "ok" : flag ? true : unknown)"#,
            "~App::Loader::Entry",
        ),
        (r#"Factory.new(flag ? "ok" : unknown)"#, "~Factory"),
        (r#"Box.new(flag ? "ok" : unknown)"#, "~Box(String)"),
        (r#"Box(String).new(flag ? "ok" : unknown)"#, "Box(String)"),
        (r#"Box(String).new(flag ? "ok" : unknown, size: 2)"#, "Bool"),
    ] {
        assert_eq!(
            query("hover", expr, "res¦ult")["contents"]["value"],
            format!("result : {expected}"),
            "{expr}"
        );
    }
    assert_eq!(
        query("hover", "Entry.new(false)", "res¦ult")["contents"]["value"],
        "result : _"
    );
}

#[test]
fn indexed_reads_and_matching_defaults_resolve_in_the_callers_namespace() {
    for expression in [
        "@cache[key]",
        "@cache.[](key)",
        "@cache.fetch(key, Entry.new(key))",
        "@cache.fetch(default: Entry.new(key), key: key)",
        "@cache.fetch(key) { Entry.new(key) }",
        "@cache.fetch(key) { |miss| @cache[miss] = Entry.new(miss) }",
        "@cache.fetch(key) { raise \"missing\" }",
        "@cache.fetch(key) do\n item = Entry.new(key)\n item\nrescue Err\n Entry.new(key)\nend",
        "@cache[key]?.not_nil!",
        "Hash(String, Hash(String, Entry)).new[key][key]",
    ] {
        assert_eq!(
            query("hover", expression, "res¦ult")["contents"]["value"],
            "result : App::Loader::Entry",
            "{expression}"
        );
    }
}

#[test]
fn optional_reads_and_nil_fallbacks_need_narrowing_before_member_lookup() {
    for expression in [
        "@cache[key]?",
        "@cache.fetch(key, nil)",
        "@cache.fetch(key) { nil }",
        "@cache.fetch(key) do\n Entry.new(key)\nrescue Err\n nil\nend",
    ] {
        assert_eq!(
            query("hover", expression, "res¦ult")["contents"]["value"],
            "result : App::Loader::Entry?",
            "{expression}"
        );
        assert!(
            query("definition", expression, "result.so¦urce")
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            query("definition", expression, "result.not_nil!.so¦urce")[0]["uri"],
            "file:///loader.cr"
        );
    }
}

#[test]
fn a_miss_contributes_all_reachable_values_to_the_result() {
    for (expression, ty) in [
        ("@cache.fetch(key, false)", "App::Loader::Entry | Bool"),
        ("@cache.fetch(key) { unknown }", "~App::Loader::Entry"),
        (
            "@cache.fetch(key) { break 0 if stop; Entry.new(key) }",
            "App::Loader::Entry | Int32",
        ),
        (
            "@cache.fetch(key) { Entry }",
            "App::Loader::Entry | App::Loader::Entry.class",
        ),
        ("@cache.fetch(key) { error.raise }", "~App::Loader::Entry"),
        (
            "@cache.fetch(key) { next nil if stop; Entry.new(key) }",
            "App::Loader::Entry?",
        ),
        (
            "@cache.fetch(key) { next 1 if stop; false }",
            "App::Loader::Entry | Bool | Int32",
        ),
        (
            "@cache.fetch(key) do\n Entry.new(key)\nrescue Err\n raise\nrescue Other\n false\nend",
            "App::Loader::Entry | Bool",
        ),
    ] {
        assert_eq!(
            query("hover", expression, "res¦ult")["contents"]["value"],
            format!("result : {ty}"),
            "{expression}"
        );
    }
}

#[test]
fn malformed_calls_and_unrelated_methods_do_not_guess_the_hit_type() {
    for expression in [
        "@cache.fetch(key)",
        "@cache.fetch(*args)",
        "Other(String, Entry).new.fetch(key) { Entry.new(key) }",
    ] {
        assert_eq!(
            query("hover", expression, "res¦ult")["contents"]["value"],
            "result : _",
            "{expression}"
        );
    }
}

#[test]
fn range_arguments_select_overloads_and_retain_both_endpoint_types() {
    for arg in ["0..3", "1...3", "0...result.size"] {
        let call = format!("\"str\"\n    take_it = {arg}");
        for value in [arg, "take_it"] {
            let source = format!("ta¦ke({value}, :title)");
            let targets = query("definition", &call, &source);
            assert_eq!(
                targets.as_array().unwrap().len(),
                1,
                "{value} / {arg}: {targets}"
            );
            assert_eq!(
                targets[0]["range"]["start"]["line"],
                LIB.lines()
                    .position(|l| l.starts_with("def take(span"))
                    .unwrap()
            );
        }
    }
    // Missing bounds and unknown bounds have different meanings in Crystal.
    for (expr, ty) in [
        ("(..)", "Range(Nil, Nil)"),
        ("1...3_i64", "Range(Int32, Int64)"),
        ("window", "Range(Int32, Int64)"),
        ("(1..)", "Range(Int32, Nil)"),
        ("(...3)", "Range(Nil, Int32)"),
        ("1..missing", "Range(Int32, _)"),
        ("missing...3", "Range(_, Int32)"),
        ("(1...3_i64).upper", "Int64"),
        ("window.lower", "Int32"),
    ] {
        assert_eq!(
            query("hover", expr, "res¦ult")["contents"]["value"],
            format!("result : {ty}"),
            "{expr}"
        );
    }
}

#[test]
fn partial_nested_sends_preserve_the_known_element_and_fallback_contract() {
    for (call, expected) in [
        ("[0]", "String"),
        ("[0]?", "String?"),
        (".fetch(0, 'x')", "Char | String"),
        (".fetch(0, missing)", "~String"),
        (".fetch(0) { false }", "Bool | String"),
    ] {
        let expression = format!("[\"a\"]{call}");
        assert_eq!(
            query("hover", &expression, "res¦ult")["contents"]["value"],
            format!("result : {expected}"),
            "{expression}"
        );
    }
}
