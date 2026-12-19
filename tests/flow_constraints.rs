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

fn check_indexed_guard(input: &str, body: &str, expected: &str) {
    let source = format!(
        "{TYPES}\nmodule App\n def self.select(x : {input})¦\n  {body}\n end\n def self.value : {input}; end\nend\n"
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
        check_indexed_guard("Input", body, expected);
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

#[test]
fn ordered_guards_narrow_values_only_on_paths_reaching_the_read() {
    for (body, expected) in [
        (
            "case x\nwhen nil; return; when String; return; end; ¦x",
            "Int32",
        ),
        (
            "case x\nwhen String; flag; when Number; return; end; ¦x",
            "String?",
        ),
        (
            "case x\nwhen String, Int32; flag; else; return; end; ¦x",
            "Int32 | String",
        ),
        (
            "case x\nwhen String; return if flag; when Int32; return; end; ¦x",
            "String?",
        ),
        (
            "case\nwhen x.nil?, x.is_a?(String); return; end; ¦x",
            "Int32",
        ),
        (
            "case x\nwhen nil; x = \"fallback\"; end; ¦x",
            "Int32 | String",
        ),
        (
            "case x\nwhen String; x = true; when nil; raise; end; ¦x",
            "Bool | Int32",
        ),
        (
            "if x.nil?; return; elsif x.is_a?(Int32); return; end; ¦x",
            "String",
        ),
        (
            "if x.nil?; flag; elsif x.is_a?(Int32); return; end; ¦x",
            "String?",
        ),
        (
            "if x.nil?; return; elsif x.is_a?(Int32); flag; else; return; end; ¦x",
            "Int32",
        ),
        (
            "if x.nil?; return; elsif x.is_a?(Int32); return if flag; end; ¦x",
            "Int32 | String",
        ),
        (
            "if x.nil?; return; elsif x.is_a?(Int32); x = true; end; ¦x",
            "Bool | String",
        ),
    ] {
        check_guard("String | Int32 | Nil", body, expected);
    }
}

#[test]
fn indexed_case_and_elsif_returns_keep_guards_in_lexical_scope() {
    for (body, expected) in [
        (
            "case x\nwhen Data; x; else; :none; end",
            "App::Data(Int32) | Symbol",
        ),
        ("case x\nwhen Empty; raise; end; x", "App::Data(Int32)?"),
        (
            "case\nwhen !x.nil? && x.responds_to?(:read); x; else; :none; end",
            "App::Data(Int32) | Symbol",
        ),
        (
            "if x.nil?; return; elsif x.is_a?(Empty); raise; end; x",
            "App::Data(Int32)?",
        ),
        (
            "case x\nwhen nil; return; when Empty; raise; end; x",
            "App::Data(Int32)?",
        ),
    ] {
        check_indexed_guard("Input?", body, expected);
    }
}

#[test]
fn logical_assignments_are_writes_only_after_their_operands() {
    for (body, ty) in [
        ("v = nil; v ||= 1; v", "Int32"),
        ("v = false; v &&= 1; v", "Bool | Int32"),
        ("v = nil; if flag; v ||= 1; end; v", "Int32?"),
        (
            "v = nil; v ||= 1; if flag; v = :x; end; v",
            "Int32 | Symbol",
        ),
    ] {
        check_result(body, ty);
    }
}

#[test]
fn select_waits_for_one_arm_and_binds_only_its_receive() {
    let source = "class Queue(T); def receive : T; end; end
def worker(q : Queue(Int32))
  select
  when received = q.receive
    p received
    \"ok\"
  when timeout(1)
    \"late\"
  end
  p received
end";
    let inside = source.replacen("p received", "p rec¦eived", 1);
    assert_eq!(
        query("hover", &inside, "")["contents"]["value"],
        "received : Int32"
    );
    let after = source.replace("p received\nend", "p rec¦eived\nend");
    assert_eq!(
        query("hover", &after, "")["contents"]["value"],
        "received : Int32?"
    );
    for (body, expected) in [
        (
            "select; when queue.receive; 1; when other.receive; 2; end",
            "Int32",
        ),
        (
            "select; when queue.receive; 1; else; :ready; end",
            "Int32 | Symbol",
        ),
        ("select; when queue.receive; 1; else; end", "Int32?"),
    ] {
        check_result(body, expected);
    }
}

#[test]
fn select_does_not_assume_the_received_value_is_truthy() {
    let source = "class Queue; def receive : String?; end; end
def worker(q : Queue)
  result = select
  when value = q.receive
    value
  else
    \"empty\"
  end
  res¦ult
end";
    assert_eq!(
        query("hover", source, "")["contents"]["value"],
        "result : String?"
    );
}

#[test]
fn postfix_rescue_assigns_the_fallback_and_ensure_only_runs_cleanup() {
    for (body, ty) in [
        ("v = 1 rescue :no; v", "Int32 | Symbol"),
        ("v = 1 rescue 2; v", "Int32"),
        ("v = 1 ensure :cleanup; v", "Int32"),
    ] {
        check_result(body, ty);
    }
}

#[test]
fn an_exception_else_sees_the_successful_body_writes() {
    let source = "def read(flag : Bool)
  begin
    count = 7
  rescue
    0
  else
    cou¦nt + 1
  ensure
    :cleanup
  end
end";
    assert_eq!(
        query("hover", source, "")["contents"]["value"],
        "count : Int32"
    );
    let use_site = format!("{}\nparsed = read(true)\npar¦sed", source.replace('¦', ""));
    assert_eq!(
        query("hover", &use_site, "")["contents"]["value"],
        "parsed : Int32"
    );
}
