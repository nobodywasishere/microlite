//! Protocol regressions from isolated Crystal 1.22.3 --no-codegen programs.
//! Crystal does not instantiate the uncalled methods. We check their bodies too.
//! These fixtures omit the prelude. See missing_methods.rs for name diagnostics.
use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///app/main.cr";

fn open(source: &str) -> Server {
    let mut s = Server::default();
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"version":1,"text":source
        }}}),
    );
    s
}

fn report(s: &mut Server) -> Vec<Value> {
    s.request(json!({"id":1,"method":"textDocument/diagnostic","params":{
        "textDocument":{"uri":URI}
    }}))
    .unwrap()["result"]["items"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn compiler_fixtures() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/semantic_calls.json")).unwrap();
    let mut failures = vec![];
    for case in cases {
        let items = report(&mut open(case["source"].as_str().unwrap()));
        if items.len() != usize::from(!case["code"].is_null())
            || items.first().is_some_and(|p| p["code"] != case["code"])
        {
            failures.push(format!(
                "{} expected {} got {items:?}",
                case["id"], case["code"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn highlight_the_argument_or_label_in_utf16() {
    for (call, message) in [
        ("take(\"🌲\", «1»)", "Too many"),
        ("take(\"🌲\", «key»: 2)", "Unknown named"),
        ("take(\"🌲\", «x»: 2)", "already supplied"),
        ("«take»()", "Missing"),
        ("take(x: «false»)", "Bool"),
    ] {
        let (before, end) = call.split_once('«').unwrap();
        let (target, after) = end.split_once('»').unwrap();
        let items = report(&mut open(&format!(
            "def take(x : String); end\n{before}{target}{after}"
        )));
        assert_eq!(items.len(), 1, "{call}: {items:?}");
        let p = &items[0];
        assert!(
            p["message"].as_str().unwrap().contains(message),
            "{call}: {p}"
        );
        let start = before.encode_utf16().count();
        assert_eq!(
            p["range"],
            json!({"start":{"line":1,"character":start},
            "end":{"line":1,"character":start+target.encode_utf16().count()}})
        );
    }
}

#[test]
fn open_world_and_incomplete_inputs_stay_quiet() {
    for call in [
        "probe(*args)",
        "probe(**opts)",
        "probe(value)",
        "unknown(1)",
        "def unused(obj); obj.probe(); end",
        "def unused(obj); probe(obj); end",
        "probe(\"x\",",
        "probe(\"x\") {",
        "probe(x: )",
        "probe(1.)",
        "macro probe(x); 1; end\nprobe(\"x\")",
    ] {
        let items = report(&mut open(&format!("def probe(x : Int32); end\n{call}")));
        assert!(
            !items.iter().any(|i| {
                let code = i["code"].as_str().unwrap();
                code.starts_with("argument-") || code == "block-mismatch"
            }),
            "{call}: {items:?}"
        );
    }
}

#[test]
fn unknown_does_not_hide_an_independent_contradiction() {
    let mut s =
        open("def take(value, *, path : String); end\ndef unused(x); take(x, path: false); end");
    let items = report(&mut s);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["code"], "argument-type");
    assert!(items[0]["message"].as_str().unwrap().contains("String"));
}

#[test]
fn literal_splats_keep_labels_and_heredoc_bodies_are_not_arguments() {
    for (call, expected) in [
        ("take(<<-TEXT\n  hello\n  TEXT\n)", None),
        ("take(*{\"x\"})", None),
        ("take(**{x: \"x\"})", None),
        ("take(**{x: 1})", Some("argument-type")),
        ("take(**{y: 1})", Some("argument-label")),
        ("take(*{*args})", None),
        ("take(*{1, 2})", Some("argument-count")),
    ] {
        let items = report(&mut open(&format!("def take(x : String); end\n{call}")));
        assert_eq!(
            items.len(),
            usize::from(expected.is_some()),
            "{call}: {items:?}"
        );
        assert_eq!(
            items.first().and_then(|i| i["code"].as_str()),
            expected,
            "{call}: {items:?}"
        );
    }
}

#[test]
fn macro_arguments_need_not_be_called() {
    for source in [
        "macro ignore(x); nil; end\ndef go(x); end\nignore(go(1,2))",
        "module M; macro ignore(x); nil; end; end\nclass C; include M; end\ndef go(x); end\nC.ignore(go(1,2))",
    ] {
        assert_eq!(report(&mut open(source)), Vec::<Value>::new());
    }
}

#[test]
fn report_an_actual_uncovered_row_not_the_union_of_all_inputs() {
    let mut server = open(
        r#"def combine(x : Int32, y : String); end
def combine(x : String, y : Int32); end
def combine(x : Int32, y : Int32); end
a = ARGV.empty? ? "a" : 1
b = ARGV.empty? ? 2 : "b"
combine(a, b)"#,
    );
    let items = report(&mut server);
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("combine(String, String)"),
        "{items:?}"
    );
}

#[test]
fn report_an_uncovered_row_even_when_the_full_product_exceeds_the_budget() {
    // The first slot rejects either union member. One check proves the error,
    // even though 18 binary unions would take 262,144 checks to exhaust.
    let params = (1..18).map(|i| format!(", p{i}")).collect::<String>();
    let bindings = (0..18)
        .map(|i| format!("x{i} = ARGV.empty? ? 1 : \"s\"\n"))
        .collect::<String>();
    let args = (0..18)
        .map(|i| format!("x{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!("def take(p0 : Bool{params}); end\n{bindings}take({args})");
    let items = report(&mut open(&source));
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["code"], "argument-type");
    assert_eq!(items[0]["message"], "Expected Bool for take, got Int32");
}

#[test]
fn flow_guards_reassignment_partial_types_and_convertible_free_variables() {
    for (body, errors) in [
        ("x = ARGV.empty? ? 1 : nil\nif x; take(x); end", 0),
        ("x = ARGV.empty? ? 1 : nil\ntake(x)", 1),
        ("x = \"x\"\nx = 1\ntake(x)", 0),
        ("x = 1\nx = \"x\"\ntake(x)", 1),
        ("x = ARGV.empty? ? 1 : unknown\ntake(x)", 0),
        ("x = ARGV.empty? ? \"x\" : unknown\ntake(x)", 1),
        ("def test(value); take(value); end", 0),
        (
            "def triple(a : T,b : T,c : T) forall T; end\nx = ARGV.empty? ? 1 : \"x\"\ntriple(x, 1, \"x\")",
            0,
        ),
        ("def pair(a : T,b : T) forall T; end\npair(1, 1_i64)", 0),
        ("def pair(a : T,b : T) forall T; end\npair(1, \"x\")", 1),
        (
            "def pair(a : T,b : T) forall T; end\ndef pair(a,b); end\npair(1,\"x\")",
            0,
        ),
    ] {
        let items = report(&mut open(&format!("def take(x : Int32); end\n{body}")));
        assert_eq!(items.len(), errors, "{body}: {items:?}");
        assert!(items.iter().all(|p| p["code"] == "argument-type"));
    }
}

#[test]
fn literal_conversions_respect_bounds_overloads_flags_and_collections() {
    for (ty, arg, bad) in [
        ("Int8", "-128", false),
        ("Int8", "-129", true),
        ("Int8", "0x7f", false),
        ("Int8", "0x80", true),
        ("UInt8", "255", false),
        ("UInt8", "256", true),
        ("Int8 | Int32", "500", false),
        ("Choice", ":red_color", false),
        ("Choice", ":RedColor", false),
        ("Choice", ":redColor", false),
        ("Choice", ":unknown", true),
        ("Choice", ":none", false),
        ("Choice", ":all", false),
        ("Choice", ":\"red\\x5fcolor\"", false),
        ("Symbol | Choice", ":other", false),
        ("Array(Int32 | String)", "[1]", false),
        ("Array(Int64)", "[1] of Int64", false),
        ("Array(Int32)", "[\"x\"]", true),
        ("Array(String?)", "[\"x\"]", false),
        ("Array(Int32)", "[unknown]", false),
    ] {
        let src = format!(
            "@[Flags]\nenum Choice\nRedColor\nBlue\nend\ndef take(x : {ty}); end\ntake({arg})"
        );
        let items = report(&mut open(&src));
        assert_eq!(items.len(), usize::from(bad), "{src}: {items:?}");
        assert!(items.iter().all(|p| p["code"] == "argument-type"));
    }
}

#[test]
fn block_outputs_are_checked_independently_of_yield_arity() {
    for (ty, body, bad) in [
        ("Int32 -> Bool", "{ |n| 1 }", true),
        ("Proc(Int32, Bool)", "{ |n| \"x\" }", true),
        ("Int32 -> Nil", "{ |n| 1 }", false),
        ("Int32 -> Void", "{ |n| 1 }", false),
        ("Int32 -> Bool", "{ |n| true }", false),
        ("Int32 -> Bool", "{ |n| raise \"oops\" }", false),
        ("Int32 ->", "{ |a,b| a }", false),
    ] {
        let src = format!("def take(& : {ty}); yield 1, 2; end\ntake {body}");
        let items = report(&mut open(&src));
        assert_eq!(items.len(), usize::from(bad), "{src}: {items:?}");
        assert!(items.iter().all(|p| p["code"] == "block-return"));
    }
}

fn replace(server: &mut Server, version: i64, text: &str) {
    server.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":URI,"version":version},"contentChanges":[{"text":text}]
    }}));
}

#[test]
fn recent_edits_get_first_use_of_the_budget_and_invalid_edits_never_stick() {
    let mut src = String::from("def take(x : Int32); end\n");
    src.push_str(&"take(1)\n".repeat(350));
    let mut s = open(&format!("{src}take(2)"));
    assert!(report(&mut s).is_empty());
    for (version, arg, count) in [(2, "\"bad\"", 1), (3, "1", 0), (4, "nil", 1), (5, "2", 0)] {
        replace(&mut s, version, &format!("{src}take({arg})"));
        let items = report(&mut s);
        assert_eq!(items.len(), count, "{arg}: {items:?}");
        assert!(
            items
                .iter()
                .all(|i| i["code"] == "argument-type" && i["range"]["start"]["line"] == 351)
        );
        assert_eq!(report(&mut s), items);
    }
}

#[test]
fn syntax_precedes_semantics_and_changed_imports_supersede_cached_answers() {
    let mut s = open("require \"./lib\"\ntake(x: 1, x: 2)\ntake(1)");
    for (expected, ty) in [(0, "Int32"), (1, "String"), (0, "Int32")] {
        s.request(
            json!({"method":"microlite/file","params":{"uri":"file:///app/lib.cr","text":
            format!("def take(x : {ty}); end")}}),
        );
        let items = report(&mut s);
        assert_eq!(items.len(), 1 + expected, "{ty}: {items:?}");
        assert_eq!(items[0]["code"], "duplicate-name");
        if expected > 0 {
            assert_eq!(items[1]["code"], "argument-type");
        }
        s.request(json!({"method":"microlite/indexing","params":{"active":true}}));
        assert_eq!(report(&mut s), items[..1]);
        s.request(json!({"method":"microlite/indexing","params":{"active":false}}));
        assert_eq!(report(&mut s), items);
    }
}

#[test]
fn ecr_uses_the_original_buffer_for_ranges() {
    let mut s = Server::default();
    let uri = "file:///app/example.ecr";
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":"<% def take(x : String); end %>\n🌲<%= take(1) %> take(1)"
        }}}),
    );
    let reply=s.request(json!({"id":1,"method":"textDocument/diagnostic","params":{"textDocument":{"uri":uri}}})).unwrap();
    let items = reply["result"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["code"], "argument-type");
    assert_eq!(items[0]["range"]["start"], json!({"line":1,"character":11}));
}

#[test]
fn discarded_syntax_and_unreachable_statements_are_not_evaluated() {
    for extra in [
        "macro ignore(x); nil; end; macro ignore(x,y); nil; end; ignore(take(1,2))",
        "def f; return 0; take(\"x\"); end; f",
        "def f; return 0; x : Bool = 1; end; f",
        "def f(a); if a; return 0; else; return 1; end; take(); end",
    ] {
        let items = report(&mut open(&format!("def take(i : Int32); end\n{extra}")));
        assert!(items.is_empty(), "{extra}: {items:?}");
    }
    for body in [
        "def f(a); return if a; take(\"x\"); end",
        "def f; take(false ? \"x\" : 1); end",
        "def f; take(\"x\"); end",
    ] {
        let items = report(&mut open(&format!("def take(i : Int32); end\n{body}")));
        assert_eq!(items.len(), 1, "{body}: {items:?}");
        assert_eq!(items[0]["code"], "argument-type");
    }
}

#[test]
fn potential_overloads_affect_only_the_lookup_that_depends_on_them() {
    let optional = "class Tea\n  def self.dispatch(arg); end\nend";
    for inline in [true, false] {
        let mut s = Server::default();
        s.request(json!({"method":"initialize","params":{
            "microliteHost":{"platform":"darwin","arch":"arm64"},
            "workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr"}]}}]
        }}));
        s.request(json!({"method":"microlite/stdlib","params":{"rootUri":"file:///sdk",
            "uri":"file:///sdk/prelude.cr","text":"class Object; end\nclass Class; end\nclass Reference; end\nstruct Int32; end\n"}}));
        s.request(json!({"method":"microlite/file","params":{"uri":"file:///app/extra.cr","text":optional}}));
        let branch = if inline {
            optional
        } else {
            r#"require "./extra""#
        };
        let source = r#"class Tea; def self.dispatch; end; end
class Coffee; def self.dispatch; end; end
{% if env("EXTRA") %}
BRANCH
{% end %}
Tea.dispatch(1)
Coffee.dispatch(1)
"#
        .replace("BRANCH", branch);
        s.request(
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":URI,"version":1,"text":source
            }}}),
        );
        let issues = report(&mut s);
        assert_eq!(issues.len(), 1, "{source} {issues:?}");
        assert_eq!(
            issues[0]["range"]["start"]["line"],
            source.lines().count() - 1,
            "{issues:?}"
        );
        assert!(issues[0]["message"].as_str().unwrap().contains("Too many"));
    }
}

#[test]
fn repeated_calls_cannot_turn_a_truncated_lookup_into_an_argument_error() {
    let mut source = String::from("class Ancestor0\n  def self.take(x, y); end\nend\n");
    for i in 1..=70 {
        source.push_str(&format!("class Ancestor{i} < Ancestor{}; end\n", i - 1));
    }
    source.push_str("class Leaf < Ancestor70\n  def self.take(x); end\nend\n");
    source.push_str("Leaf.take(1, 2)\nLeaf.take(3, 4)\nAncestor0.take(5)\n");
    let items = report(&mut open(&source));
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(
        items[0]["range"]["start"]["line"],
        source.lines().count() - 1
    );
}

#[test]
fn a_typed_argument_needs_an_actual_initializer() {
    for (binding, count) in [
        ("value : Int32 = 1", 1),
        ("value : Int32", 0),
        ("value : Int32 = unknown", 0),
    ] {
        let mut s = open(&format!(
            "def consume(x : String); end\n{binding}\nconsume(value)"
        ));
        let errors = report(&mut s);
        assert_eq!(
            errors
                .iter()
                .filter(|e| e["code"] == "argument-type")
                .count(),
            count,
            "{binding}: {errors:?}"
        );
    }
}
