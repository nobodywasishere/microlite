use microlite::Server;
use serde_json::{Value, json};

fn query(method: &str, text: &str, lib: &str) -> Value {
    let uri = "file:///main.cr";
    let mut server = Server::default();
    if !lib.is_empty() {
        server.request(json!({"method":"microlite/file","params":{
            "uri":"file:///lib.cr","text":lib
        }}));
    }
    let (left, right) = text.split_once('¦').unwrap();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("{left}{right}")}
    }}));
    let line = left.matches('\n').count();
    let character = left.rsplit('\n').next().unwrap().encode_utf16().count();
    server.request(json!({"method":format!("textDocument/{method}"), "id":1, "params":{
        "textDocument":{"uri":uri}, "position":{"line":line, "character":character},
        "range":{"start":{"line":line, "character":character},"end":{"line":line + 1, "character":0}}
    }})).unwrap()["result"].clone()
}

fn check_result(body: &str, expected: &str) {
    let source = format!("def read(flag : Bool)¦\n {body}\nend\n");
    let hints = query("inlayHint", &source, "");
    assert_eq!(
        hints[0]["label"],
        format!(": {expected}"),
        "{source} {hints}"
    );
    let lib = source.replace('¦', "");
    let hover = query(
        "hover",
        "require \"./lib\"\nresult = read(true)\n¦result\n",
        &lib,
    );
    assert_eq!(
        hover["contents"]["value"],
        format!("result : {expected}"),
        "{source} {hover}"
    );
}

#[test]
fn loop_results_join_break_values_and_possible_condition_exit() {
    for (body, expected) in [
        ("while flag; break 1; end", "Int32?"),
        ("while true; break 1; end", "Int32"),
        ("until false; break 1; end", "Int32"),
        ("while ((true)); break; end", "Nil"),
        (
            "while true; break 1 if flag; break \"a\"; end",
            "Int32 | String",
        ),
        ("while true; break 1 if flag; break missing; end", "~Int32"),
        ("while true; break 1, \"two\"; end", "{Int32, String}"),
        ("while flag; :ignored; end", "Nil"),
        (
            "while true; return 1 if flag; break \"done\"; end",
            "Int32 | String",
        ),
        ("while true; next; break 2; end", "NoReturn"),
        ("while true; end; 1", "NoReturn"),
        ("while true; break \"ignored\"; end; 1", "Int32"),
        ("while true; return 1; end; false", "Int32"),
        (
            "while true; break (flag ? 1 : \"two\"); end",
            "Int32 | String",
        ),
    ] {
        check_result(body, expected);
    }
}

#[test]
fn nested_breaks_and_next_values_belong_to_their_nearest_loop_or_block() {
    for (body, expected) in [
        (
            "while true; while true; break 1; end; break false; end",
            "Bool",
        ),
        (
            "while true; values.each { break 1 }; break :done; end",
            "Symbol",
        ),
        ("while true; values.each { break 1 }; end", "NoReturn"),
        (
            "while true; values.each { return 1 }; break :done; end",
            "Int32 | Symbol",
        ),
        (
            "while flag; while true; return 1; end; break :dead; end",
            "Int32?",
        ),
        ("while flag; next; return 1; end; false", "Bool"),
        ("return 1, :done", "{Int32, Symbol}"),
    ] {
        check_result(body, expected);
    }
}

fn check_guard(ty: &str, body: &str, expected: &str) {
    let source = format!("def read(x : {ty}, flag : Bool)\n {body}\nend\n");
    let hover = query("hover", &source, "");
    assert_eq!(
        hover["contents"]["value"],
        format!("x : {expected}"),
        "{source} {hover}"
    );
}

#[test]
fn a_loop_without_a_reachable_break_exits_through_the_final_condition() {
    for body in [
        "while x.nil?; x = \"value\"; end; ¦x",
        "until x; x = flag ? \"value\" : nil; end; ¦x",
        "while !x; x = \"str\"; while true; break; end; end; ¦x",
        "while x.nil?; items.each { break if flag }; x = \"value\"; end; ¦x",
        "while !x; return; break; end; ¦x",
    ] {
        check_guard("String?", body, "String");
    }
    check_guard(
        "String?",
        "while x.nil?; break if flag; x = \"value\"; end; ¦x",
        "String?",
    );
    check_guard("String?", "until x; break; end; ¦x", "String?");
    check_guard(
        "String?",
        "while !x; x = \"value\"; end; x = nil; ¦x",
        "Nil",
    );
}

const TYPES: &str = r#"module App
  module Reader
    def read(key : String); 1; end
  end
  class Data(T)
    include Reader
  end
  class Empty; end
  alias Input = Data(Int32) | Empty
end"#;

#[test]
fn responds_to_filters_receiver_arms_using_the_method_index() {
    for (body, expected) in [
        ("if x.responds_to?(:read); ¦x; end", "App::Data(Int32)"),
        ("x.responds_to?(:read) && ¦x", "App::Data(Int32)"),
        ("return if x.responds_to?(:read); ¦x", "App::Empty"),
        ("if !x.responds_to?(:read); ¦x; end", "App::Empty"),
        (
            "if x.responds_to?(method); ¦x; end",
            "App::Data(Int32) | App::Empty",
        ),
        ("if x.responds_to?(:read); x = 1; ¦x; end", "Int32"),
    ] {
        let source = format!("{TYPES}\ndef read(x : App::Input)\n {body}\nend\n");
        let hover = query("hover", &source, "");
        assert_eq!(
            hover["contents"]["value"],
            format!("x : {expected}"),
            "{source} {hover}"
        );
    }
    let source = format!(
        "{TYPES}\ndef show(x : App::Input)\n return unless x.responds_to?(:read)\n x.re¦ad(\"value\")\nend"
    );
    assert_eq!(
        query("definition", &source, "")[0]["range"]["start"]["line"],
        2
    );
    let source = format!(
        "{TYPES}\ndef show(x : App::Input | _)\n return unless x.responds_to?(:read)\n ¦x\nend"
    );
    assert_eq!(
        query("hover", &source, "")["contents"]["value"],
        "x : ~App::Data(Int32)"
    );
}

#[test]
fn unopened_method_summaries_keep_the_same_constraints_as_their_bodies() {
    for (body, expected) in [
        (
            "return unless x.responds_to?(:read); x",
            "App::Data(Int32)?",
        ),
        ("raise unless x.responds_to?(:read); x", "App::Data(Int32)"),
        ("raise if x.responds_to?(:read); x", "App::Empty"),
        (
            "return x if x.is_a?(Data); :missing",
            "App::Data(Int32) | Symbol",
        ),
        ("return if x.is_a?(Data); x", "App::Empty?"),
        (
            "if x.is_a?(Data); x; else; :fallback; end",
            "App::Data(Int32) | Symbol",
        ),
        ("return if !x || x.is_a?(Empty); x", "App::Data(Int32)?"),
        (
            "return x if x.responds_to?(:read) || unknown; nil",
            "App::Data(Int32) | App::Empty | Nil",
        ),
        ("return if x.is_a?(Data); x = \"new\"; x", "String?"),
    ] {
        let source = format!(
            "{TYPES}\nmodule App\n def self.select(x : Input)¦\n  {body}\n end\n def self.value : Input; end\nend\n"
        );
        let hints = query("inlayHint", &source, "");
        assert_eq!(
            hints[0]["label"],
            format!(": {expected}"),
            "{source} {hints}"
        );
        let hover = query(
            "hover",
            "require \"./lib\"\nresult = App.select(App.value)\n¦result",
            &source.replace('¦', ""),
        );
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{source} {hover}"
        );
    }
}

#[test]
fn each_use_of_a_guarded_parameter_gets_an_independent_substitution() {
    let lib = "def choose(x)\n raise unless x.is_a?(String)\n x\nend";
    for (input, expected) in [
        ("1", "NoReturn"),
        ("\"yes\"", "String"),
        ("missing", "String"),
    ] {
        let src = format!("require \"./lib\"\nresult = choose({input})\n¦result");
        let hover = query("hover", &src, lib);
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{src} {hover}"
        );
    }
}
