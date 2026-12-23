use microlite::Server;
use serde_json::{Value, json};

fn hint(source: &str, expected: &str) {
    let uri = "file:///app.cr";
    let (left, right) = source.split_once('¦').unwrap();
    let text = format!("{left}{right}\n");
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":text}
    }}));
    let end = text.matches('\n').count();
    let result = server
        .request(json!({"id":1,"method":"textDocument/inlayHint","params":{
            "textDocument":{"uri":uri},
            "range":{"start":{"line":0,"character":0},"end":{"line":end,"character":0}}
        }}))
        .unwrap();
    let pos = json!({"line": left.matches('\n').count(),
        "character": left.rsplit('\n').next().unwrap().encode_utf16().count()});
    let hints = result["result"].as_array().unwrap();
    let labels: Vec<&Value> = hints
        .iter()
        .filter(|h| h["kind"] == 1 && h["position"] == pos)
        .map(|h| &h["label"])
        .collect();
    if expected == ":" {
        assert_eq!(labels, [&json!(":")], "{source}\n{hints:?}");
    } else if expected.is_empty() {
        assert!(labels.is_empty(), "{source}\n{hints:?}");
    } else {
        assert_eq!(
            labels,
            [&json!(format!(": {expected}"))],
            "{source}\n{hints:?}"
        );
    }
}

#[test]
fn proc_call_uses_the_callable_result_on_each_receiver_arm() {
    for (source, expected) in [
        (
            "callback = ->(arg : Int32) { \"ok\" }\nresult¦ = callback.call(1)",
            "String",
        ),
        (
            "def invoke(fn : Int32 -> String)¦; fn.call(1); end",
            "String",
        ),
        ("def invoke(fn : Proc(Bool))¦; fn.call; end", "Bool"),
        (
            "def invoke(fn : Proc(String) | Proc(Bool))¦; fn.call; end",
            "Bool | String",
        ),
        (
            "def invoke(fn : Proc(Proc(Int32)))¦; fn.call.call; end",
            "Int32",
        ),
        (
            "def invoke(fn : Proc(Int32, String?))¦; fn.call(0); end",
            "String?",
        ),
        (
            "class Job\n def call : Symbol; :done; end\nend\ndef invoke(fn : Proc(Bool) | Job)¦; fn.call; end",
            "Bool | Symbol",
        ),
        (
            "struct Proc\n def call(*args : *T) : R; end\nend\ndef invoke(fn : Proc(String))¦; fn.call; end",
            "String",
        ),
    ] {
        hint(source, expected);
    }
}

#[test]
fn heredoc_expressions_have_string_type_before_the_extra_body_node() {
    hint("msg¦ = <<-TEXT\n  hello\n  TEXT", "String");
    hint(
        "def render(name : String)¦\n  <<-HTML\n    <b>#{name}</b>\n    HTML\nend",
        "String",
    );
    hint(
        "def template\n  <<-'RAW'\n    #{unchanged}\n    RAW\nend\nraw¦ = template",
        "String",
    );
}

#[test]
fn method_tails_use_local_evidence_and_the_signature_end() {
    for (source, expected) in [
        ("def empty¦\n # no result\nend", "Nil"),
        ("def value()¦; 2_i64; end", "Int64"),
        (
            "def echo(text : String)¦\n copy = text\n copy # trailing comment\nend",
            "String",
        ),
        ("def fallback(limit = 10)¦; limit; end", "Int32"),
        ("def save¦\n flag = false\n @saved = flag\nend", "Bool"),
        (
            "def build(\n name : String,\n)¦\n title = name\n return title\nend",
            "String",
        ),
        ("private def tag(name = \"💎\")¦; name; end", "String"),
        (
            "class Box\n def initialize(@name : String, @id : Int32)¦; end\nend",
            "",
        ),
        ("class Box\n def initialize¦; @ready = true; end\nend", ""),
        ("class Box\n def self.initialize¦; true; end\nend", "Bool"),
        ("class Box\n def same¦; self; end\nend", "Box"),
        ("def known¦ : String; \"ok\"; end", ""),
        ("def known(key : String)¦ : Int32; 1; end", ""),
    ] {
        hint(source, expected);
    }
}

#[test]
fn explicit_returns_and_fallthrough_are_merged_only_when_reachable() {
    for (body, expected) in [
        ("1\nrescue IO::Error\n \"fallback\"", "Int32 | String"),
        (
            "items.each { return 1 if ready }; \"outer\"",
            "Int32 | String",
        ),
        ("ready ? 1 : \"other\"", "Int32 | String"),
        ("return 1 if ready; \"other\"", "Int32 | String"),
        (
            "if ready && (return 1); true; end; \"text\"",
            "Int32 | String",
        ),
        (
            "text = \"a\"; if ready; text = 2; end; text",
            "Int32 | String",
        ),
        ("count = 1; count = false if ready; count", "Bool | Int32"),
        (
            "value = 1; items.each { value = false }; value",
            "Bool | Int32",
        ),
        (
            "callback = ->(n : Int32) { n }; callback",
            "Proc(Int32, Int32)",
        ),
        ("return", "Nil"),
        ("count = 1; count = 2 if ready; count", "Int32"),
        (
            "count = 1; count = 2 if ready; count = false; count",
            "Bool",
        ),
        ("return 1; \"unreachable\"", "Int32"),
        ("return unless ready; \"ready\"", "String?"),
        ("return true if ready", "Bool?"),
        ("if ready; return 1; else; return 2; end; \"dead\"", "Int32"),
        ("if ready; 1; elsif other; nil; else; 2; end", "Int32?"),
        ("unless ready; false; end", "Bool?"),
        ("ready ? 10 : 12", "Int32"),
        ("ready ? nil : \"value\"", "String?"),
        ("case ready\nwhen true\n 1\nwhen false\n 2\nend", "Int32?"),
        ("case ready\nwhen true\n 1\nelse\n 2\nend", "Int32"),
        ("raise \"stop\" unless ready; 1", "Int32"),
        ("raise \"stop\"", "NoReturn"),
        ("fn = ->{ return 42 }; \"outer\"", "String"),
        ("items.each { |item| return nil if item }; 1", "Int32?"),
    ] {
        hint(
            &format!("def choose(ready : Bool)¦\n {body}\nend"),
            expected,
        );
    }
}

#[test]
fn uncalled_method_unites_explicit_returns_and_implicit_tail() {
    hint(
        r#"def unused(a : Bool)¦
  if a
    return 1
  end

  ""
end"#,
        "Int32 | String",
    );
    for (body, expected) in [
        (
            "return if ready; ready ? 4 : :other",
            "Int32 | Symbol | Nil",
        ),
        ("return 1 if ready; raise \"stop\"", "Int32"),
        ("if ready; raise; else; raise \"stop\"; end", "NoReturn"),
        ("1 rescue :failure", "Int32 | Symbol"),
        ("begin; 1; rescue; nil; else; \"ok\"; end", "String?"),
        (
            "case ready\nwhen true\n :ok\nwhen false\n 3\nend",
            "Int32 | Symbol | Nil",
        ),
        (
            "value = 1; items.each { |value| value = false }; value",
            "Int32",
        ),
        (
            "value = 1; items.each { value = false }; value = :last; value",
            "Symbol",
        ),
        (
            "return 1 if ready; return \"yes\"; unknown",
            "Int32 | String",
        ),
    ] {
        hint(
            &format!("def unused(ready : Bool)¦\n  {body}\nend"),
            expected,
        );
    }
}

#[test]
fn unresolved_alternatives_keep_known_information() {
    for (body, expected) in [
        ("value = 1; items.each { value = missing }; value", "~Int32"),
        ("x = 1; x = unresolved if ready; x", "~Int32"),
        ("if ready; 1; else; unknown; end", "~Int32"),
        ("return unknown if ready; false", "~Bool"),
        ("return nil if ready; unresolved", "~Nil"),
        (
            "return 1 if ready; unknown rescue :failed",
            "~(Int32 | Symbol)",
        ),
        ("if ready; unknown; else; other; end", "_"),
    ] {
        hint(&format!("def parse(ready : Bool)¦\n {body}\nend"), expected);
    }
}

#[test]
fn unresolved_paths_do_not_claim_a_type() {
    for body in ["unresolved", "1 +", "name = \"hello\"\n name."] {
        hint(&format!("def parse(ready : Bool)¦\n {body}\nend"), "_");
    }
}

#[test]
fn rescue_arms_are_part_of_the_method_and_caller_result() {
    let read = "class Input; def self.read : String; raise \"error\"; end; end";
    let load = "def load; Input.read; rescue; nil; end";
    hint(
        &format!("{read}\n{}", load.replace("load", "load¦")),
        "String?",
    );
    hint(&format!("{read}\n{load}\ncopy¦ = load"), "String?");
    hint("def read¦; 1; rescue IO::Error; 2; rescue; end", "Int32?");
    hint("def read¦; 1; rescue; nil; else; true; end", "Bool?");
    hint("def read¦; begin; 1; rescue; nil; end; end", "Int32?");
    hint(
        "def read; 1; rescue; false; end\ncopy¦ = read",
        "Bool | Int32",
    );
}

#[test]
fn ensure_runs_after_the_result_has_been_chosen() {
    for (body, ty) in [
        ("1; ensure; cleanup", "Int32"),
        ("1; ensure; false", "Int32"),
        ("item = 1; item; ensure; item = false", "Int32"),
        ("1; ensure; items.each { next if ready; break }", "Int32"),
        ("1; ensure; ready || next", "_"),
        (
            "return :done if ready; 1; ensure; cleanup if ready",
            "Int32 | Symbol",
        ),
        ("1; rescue; false; else; :ok; ensure; 3.0", "Bool | Symbol"),
        ("begin; 1; ensure; false; end", "Int32"),
        ("1 ensure false", "Int32"),
        ("1; ensure; raise if ready", "Int32"),
        ("return 1; ensure; raise", "NoReturn"),
        ("1; ensure; return false", "_"),
        ("1; ensure; return if ready", "_"),
        ("1; ensure; items.each { return false }", "_"),
    ] {
        let method = format!("def read(ready : Bool)¦\n {body}\nend");
        hint(&method, ty);
        hint(
            &format!("{}\ncopy¦ = read(true)", method.replace('¦', "")),
            ty,
        );
    }
}

#[test]
fn caller_and_copy_use_the_types_reaching_the_end_of_a_branch_or_loop() {
    for (body, ty) in [
        ("x = 1 if flag", "Int32?"),
        ("x = 1; x = nil if flag", "Int32?"),
        ("x = 1; flag && (x = nil)", "Int32?"),
        ("x = 1; if flag; x = true; else; x = false; end", "Bool"),
        ("x = nil; while true; x = 1; break; end", "Int32"),
        ("x = nil; until false; x = 1; break; end", "Int32"),
        (
            "x = nil; while true; break if flag; x = 1; break; end",
            "Int32?",
        ),
        ("x = 1; while flag; x = nil; break; end", "Int32?"),
    ] {
        let source = format!(
            "def x; \"shadow\"; end\ndef read(flag : Bool)\n {body}\n copy = x\n copy\nend\nanswer = read(true)"
        );
        for marker in ["read(flag : Bool)", "copy =", "answer ="] {
            let before = marker.trim_end_matches(" =");
            hint(&source.replacen(before, &format!("{before}¦"), 1), ty);
        }
    }
}

#[test]
fn a_half_typed_exit_does_not_hide_other_reachable_values() {
    for (body, expected) in [
        ("return 1 if flag\n  item.", "~Int32"),
        ("name = \"hello\"\n if flag\n name.\nend", "~Nil"),
        ("if flag\n    item.\n  else\n    :ok\n  end", "~Symbol"),
        ("if flag\n    return 5\n  end\n  item.", "~Int32"),
        ("return 1 if flag\n  2 +", "~Int32"),
        ("return :ok if flag\n  foo(", "~Symbol"),
    ] {
        hint(&format!("def pick(flag : Bool)¦\n  {body}\nend"), expected);
    }
}

#[test]
fn logical_assignment_tails_use_the_same_truthiness_rules_as_boolean_operators() {
    for (body, expected) in [
        ("@value ||= String.new", "String"),
        ("@value ||= missing", "~String"),
        ("@value &&= 2", "Int32?"),
        ("@value += 1", "_"),
        ("x = nil; x ||= 2", "Int32"),
        ("x = true; x &&= 2", "Bool | Int32"),
    ] {
        hint(
            &format!("class Cache\n @value : String?\n def get¦\n  {body}\n end\nend"),
            expected,
        );
    }
}

#[test]
fn first_assignments_compact_only_matching_explicit_initializers() {
    hint("class Job; end\njob¦ = Job.new", ":");
    hint(
        "class Job; def initialize(id : Int32); end; end\njob¦ = Job.new(1)",
        ":",
    );
    hint("names¦ = [] of String", ":");
    hint("counts¦ = {} of String => Int32", ":");
    hint("names¦ = [\"Ada\"] of String", "Array(String)");
    hint(
        "counts¦ = {\"a\" => 1} of String => Int32",
        "Hash(String, Int32)",
    );
    hint(
        "class Job; def self.new : String; \"job\"; end; end\njob¦ = Job.new",
        "String",
    );
    hint("class Job; end\njob = Job.new\njob¦ = Job.new", "");
}

#[test]
fn compact_class_calls_require_the_exact_receiver_type() {
    let lib = r#"class User
  def self.from_json(text : String) : User; new; end
  def self.bind; new; end
  def self.find : User?; nil; end
  def self.count : Int32; 0; end
  def copy : User; self; end
end"#;
    for (call, label) in [
        (r#"User.from_json("{}")"#, ":"),
        ("User.bind", ":"),
        ("User.find", "User?"),
        ("User.count", "Int32"),
        ("User.new.copy", "User"),
    ] {
        hint(&format!("{lib}\nresult¦ = {call}"), label);
    }
}

#[test]
fn fields_compact_only_when_the_initializer_spells_out_their_type() {
    let source = r#"module App
  class Provider; end
  struct Registry
    getter inner
    def initialize
      @inner¦ = Hash(String, Provider).new
    end
  end
end"#;
    hint(source, ":");
    hint(
        "class Cache\n  @@entries¦ = {} of String => Int32\nend",
        ":",
    );
    hint(
        "class Cache\n  def initialize\n    @limit¦ = 10\n  end\nend",
        "Int32",
    );
}

#[test]
fn constants_compact_only_matching_explicit_initializers() {
    hint(
        "module App\n  Registry¦ = RegistryMap.new\n  struct RegistryMap; end\nend",
        ":",
    );
    hint("NAMES¦ = [] of String", ":");
    hint("COUNTS¦ = {} of String => Int32", ":");
    hint(
        "class Job; def self.count : Int32; 0; end; end\nCOUNT¦ = Job.count",
        "Int32",
    );
}

#[test]
fn named_tuple_hints_leave_out_their_keys() {
    // A literal already shows the keys, so it only gets the marker.
    hint("opts¦ = {name: \"a\", size: 1}", ":");
    hint(
        "class Job\n  def initialize\n    @opts¦ = {retries: 3}\n  end\nend",
        ":",
    );
    hint("LIMITS¦ = {low: 1, high: 9}", ":");
    // Elsewhere the hint names the kind without listing every key.
    hint(
        "def config : NamedTuple(path: String, debug: Bool); end\nconf¦ = config",
        "NamedTuple",
    );
    hint("def defaults¦\n  {retries: 3}\nend", "NamedTuple");
    hint("def run(opts¦ = {retries: 3}); end", "NamedTuple");
    hint(
        "def maybe : NamedTuple(a: Int32)?; end\nvalue¦ = maybe",
        "NamedTuple?",
    );
    hint("pair¦ = {1, \"a\"}", "{Int32, String}");
    // Nested named tuples drop their keys too.
    hint("rows¦ = [{id: 1, name: \"a\"}]", "Array(NamedTuple)");
    hint(
        "def index : Hash(String, NamedTuple(id: Int32, tags: Array(String))); end\nall¦ = index",
        "Hash(String, NamedTuple)",
    );
    hint("pair¦ = {1, {ok: true}}", "{Int32, NamedTuple}");
}

#[test]
fn named_tuple_hover_keeps_the_full_type() {
    let uri = "file:///app.cr";
    let text = "def config : NamedTuple(path: String, debug: Bool); end\nconf = config\nconf\n";
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":text}
    }}));
    let hover = server
        .request(json!({"id":1,"method":"textDocument/hover","params":{
            "textDocument":{"uri":uri},"position":{"line":2,"character":1}
        }}))
        .unwrap();
    assert_eq!(
        hover["result"]["contents"]["value"], "conf : NamedTuple(path: String, debug: Bool)",
        "{hover}"
    );
}

#[test]
fn a_local_return_type_is_recomputed_after_repairing_a_method_body() {
    let uri = "file:///app.cr";
    let bad = "def choose\n  \"ok\"\nensure\n  return 1\nend\nresult = choose\n";
    let good = "def choose\n  loop do\n    break \"ok\"\n  end\nend\nresult = choose\n";
    let prepare = || {
        let mut server = Server::default();
        server.index_stdlib(
            "file:///sdk/prelude.cr",
            Some("def loop(&)\n  while true\n    yield\n  end\nend\n"),
            Some("file:///sdk"),
        );
        server
    };
    let query = |server: &mut Server| {
        let hints = server
            .request(json!({
                "id":1,"method":"textDocument/inlayHint","params":{
                    "textDocument":{"uri":uri},
                    "range":{"start":{"line":0,"character":0},"end":{"line":6,"character":0}}
                }
            }))
            .unwrap();
        let hover = server
            .request(json!({
                "id":2,"method":"textDocument/hover","params":{
                    "textDocument":{"uri":uri},"position":{"line":5,"character":1}
                }
            }))
            .unwrap();
        (hints, hover)
    };
    let open = |server: &mut Server, source: &str| {
        server.request(json!({"method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"text":source,"version":1}
        }}));
    };
    let mut fresh = prepare();
    open(&mut fresh, good);
    let expected = query(&mut fresh);
    assert_eq!(expected.1["result"]["contents"]["value"], "result : String");

    let mut edited = prepare();
    open(&mut edited, bad);
    let _ = query(&mut edited);
    edited.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":good}]
    }}));
    assert_eq!(query(&mut edited), expected);
}
