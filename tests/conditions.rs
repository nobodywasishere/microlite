use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class User
  def ready? : Bool; true; end
end
def find : User?; nil; end
class Context
  def [](key : String) : User?; nil; end
end
def scan(& : User? ->); end
"#;

fn query(method: &str, marked: &str) -> Value {
    let mut s = Server::default();
    let uri = "file:///app.cr";
    let (before, after) = marked.split_once('¦').unwrap();
    s.index_source("file:///lib.cr", Some(LIB), None);
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")
        }}}),
    );
    let result = s
        .request(
            json!({"id":1, "method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":uri},"position":{
                    "line":before.matches('\n').count()+1,
                    "character":before.rsplit('\n').next().unwrap().encode_utf16().count()
                }
            }}),
        )
        .unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

#[test]
fn assignment_is_visible_in_the_rest_of_the_condition_and_its_body() {
    let source = "if ((ctx = Context.new[\"ctx\"])) && !ctx.ready?\n  ctx.ready?\nend";
    for marked in [
        source.replace("!ctx", "!c¦tx"),
        source.replace("  ctx", "  c¦tx"),
    ] {
        let local = query("definition", &marked);
        assert_eq!(local[0]["uri"], "file:///app.cr");
        assert_eq!(local[0]["range"]["start"], json!({"line":1, "character":5}));
        assert_eq!(query("hover", &marked)["contents"]["value"], "ctx : User");
    }
    let member = query("definition", &source.replace("!ctx.ready?", "!ctx.re¦ady?"));
    assert_eq!(member[0]["uri"], "file:///lib.cr");
    let choices = query("completion", &source.replace("  ctx.ready?", "  ctx.¦"));
    assert!(
        choices
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "ready?")
    );
}

#[test]
fn only_truthy_paths_remove_nil() {
    for source in [
        "(x = find) && x.re¦ady?",
        "if (x = find) && # comment\n x.re¦ady?\nend",
        "if (x = find) && ((y = find)) && x.ready?\n y.re¦ady?\nend",
        "if (x = find) && (ready || other)\n x.re¦ady?\nend",
        "unless !(x = find)\n x.re¦ady?\nend",
        "if other\nelsif x = find\n x.re¦ady?\nend",
        "while x = find\n x.re¦ady?\nend",
        "(x = find) ? x.re¦ady? : false",
        "def check(x : User?)\n x.re¦ady? if x\nend",
        "def check(x : User?)\n if x\n x.re¦ady?\n end\nend",
    ] {
        assert_eq!(
            query("definition", source)[0]["uri"],
            "file:///lib.cr",
            "{source}"
        );
    }
    for source in [
        "(x = find) || x.re¦ady?",
        "if (x = find) || other\n x.re¦ady?\nend",
        "if other || (x = find)\n x.re¦ady?\nend",
        "if (x = find) && other\nelse\n x.re¦ady?\nend",
        "if !(x = find)\n x.re¦ady?\nend",
        "unless (x = find)\n x.re¦ady?\nend",
        "x = find\nif foo(x)\n x.re¦ady?\nend",
        "x = find\nx.re¦ady? if x || other",
    ] {
        assert_eq!(query("definition", source), json!([]), "{source}");
    }
    assert_eq!(
        query("hover", "(x = find) || ¦x")["contents"]["value"],
        "x : Nil"
    );
}

#[test]
fn nearest_binding_wins_and_conditions_never_leak_into_unrelated_scopes() {
    for source in [
        "if x = find\n x = find\n x.re¦ady?\nend",
        "if x = find\n scan { |x| x.re¦ady? }\nend",
        "x = find\nscan { |x| x.re¦ady? } if x",
        "if x = find\nend\ndef unrelated\n x.re¦ady?\nend",
        "if x.re¦ady? && (x = find)\nend",
        "if (x = x.re¦ady?)\nend",
    ] {
        assert_eq!(query("definition", source), json!([]), "{source}");
    }
    let source = "if (x = find) && (x = find)\n ¦x\nend";
    assert_eq!(
        query("definition", source)[0]["range"]["start"]["character"],
        18
    );
}

#[test]
fn conditional_writes_shadow_methods_after_the_statement() {
    let source =
        "def value; \"shadow\"; end\ndef pick(flag : Bool)\n value = 1 if flag\n ¦value\nend";
    let target = query("definition", source);
    assert_eq!(target[0]["range"]["start"], json!({"line":3,"character":1}));
    assert_eq!(
        query("hover", source)["contents"]["value"],
        "value : Int32?"
    );
    let guarded =
        "def choose(flag : Bool)\n item = User.new unless flag\n if item\n item.re¦ady?\n end\nend";
    assert_eq!(query("definition", guarded)[0]["uri"], "file:///lib.cr");
    assert_eq!(
        query("definition", &guarded.replace(" if item", " if flag")),
        json!([])
    );
}

#[test]
fn joined_values_respect_prior_writes_and_subsequent_assignments() {
    for (body, ty) in [
        ("if flag; x = 1; else; x = 2; end", "Int32"),
        ("x = \"a\"; if flag; x = 1; else; x = 2; end", "Int32"),
        ("x = 1; x = nil if flag", "Int32?"),
        ("flag && (x = 1)", "Int32?"),
        ("x = 1 if flag; x = true", "Bool"),
        ("if flag; x = 1; else; return; end", "Int32"),
        ("x = nil; while true; x = 1; break; end", "Int32"),
        ("x = nil; while flag; x = 1; break; end", "Int32?"),
        ("if flag; x = 1; else; raise \"stop\"; end", "Int32"),
        ("case flag; when true; x = 1; else; x = 2; end", "Int32"),
        ("case flag; when true; x = 1; end", "Int32?"),
        ("x = 1 if flag; x = 2 if flag", "Int32?"),
        ("x = nil; while (true); x = 1; break; end", "Int32"),
    ] {
        let source = format!("def read(flag : Bool)\n {body}\n ¦x\nend");
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            format!("x : {ty}"),
            "{source}"
        );
    }
}

#[test]
fn protected_writes_reach_reads_after_the_whole_statement() {
    for (body, ty) in [
        ("begin; x = 1; end", "Int32"),
        (
            "begin; x = 1; rescue ex : Exception; x = ex; ensure; clean = true; end",
            "Exception | Int32",
        ),
        (
            "begin; x = 1; rescue; x = true; else; x = \"ok\"; end",
            "Bool | String",
        ),
        ("begin; x = 1; rescue; return; end", "Int32"),
        ("begin; x = 1; rescue; end", "Int32?"),
        ("begin; work; rescue; x = false; end", "Bool?"),
        ("x = \"old\"; begin; x = 1; rescue; end", "Int32 | String"),
        (
            "begin; x = 1; rescue; x = true; ensure; x = \"done\"; end",
            "String",
        ),
        ("begin; work; ensure; x = true; end", "Bool"),
        (
            "x = nil; while true; begin; x = 1; break; ensure; x = false; end; end",
            "Bool",
        ),
    ] {
        let source = format!("def read\n {body}\n ¦x\nend");
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            format!("x : {ty}"),
            "{source}"
        );
    }
    let source = "def read\n begin\n  user = User.new\n rescue\n  return\n end\n user.re¦ady?\nend";
    assert_eq!(query("definition", source)[0]["uri"], "file:///lib.cr");
}

#[test]
fn fallback_values_preserve_agreeing_types_and_remove_only_the_left_nil() {
    let source = "def show(items : Array(Range(Int64, Int64))?, a : Int64, b : Int64)\n list = items || [a..b]\n ¦list\nend";
    assert_eq!(
        query("hover", source)["contents"]["value"],
        "list : Array(Range(Int64, Int64))"
    );
    for (fallback, ty) in [("User.new", "User"), ("nil", "User?"), ("find", "User?")] {
        let expr = format!("u = find || {fallback}\n¦u");
        assert_eq!(
            query("hover", &expr)["contents"]["value"],
            format!("u : {ty}")
        );
    }
    assert_eq!(
        query("hover", "u = find || 1\n¦u")["contents"]["value"],
        "u : Int32 | User"
    );
    assert_eq!(
        query("definition", "u = find || User.new\nu.re¦ady?")[0]["uri"],
        "file:///lib.cr"
    );
}

#[test]
fn a_replaced_nullable_value_only_survives_on_the_guarded_path() {
    for branch in [
        "if user; user.ready?; else; user = User.new; end",
        "if user.nil?; user = User.new; end",
        "unless user; user = User.new; end",
        "user = User.new unless user",
        "user = User.new if user.nil?",
        "user || (user = User.new)",
        "user.nil? && (user = User.new)",
        "user ? notify : (user = User.new)",
        "if user; notify; elsif flag; user = User.new; else; return; end",
    ] {
        let source =
            format!("def read(ctx : Context)\n user = ctx[\"id\"]\n {branch}\n user.re¦ady?\nend");
        assert_eq!(
            query("definition", &source)[0]["uri"],
            "file:///lib.cr",
            "{branch}"
        );
        assert_eq!(
            query("hover", &source.replace("user.re¦ady?", "¦user"))["contents"]["value"],
            "user : User",
            "{branch}"
        );
    }
}

#[test]
fn a_conditional_write_only_refines_the_unchanged_alternative() {
    for (initial, branch, expected) in [
        ("find", "user = 1 unless user", "Int32 | User"),
        ("find", "user = 1 if user", "Int32?"),
        ("find", "user = find unless user", "User?"),
        ("find", "user = User.new if flag", "User?"),
        (
            "find",
            "if user; notify; else; user = User.new if flag; end",
            "User?",
        ),
        ("find", "user = User.new if user.nil? && flag", "User?"),
        ("find", "user = User.new unless user || flag", "User?"),
        ("find", "user = User.new if user.nil? || flag", "User"),
        ("nil", "user = User.new unless user", "User"),
        (
            "flag ? 1 : find",
            "user = User.new if user.is_a?(Int32)",
            "User?",
        ),
        (
            "flag ? false : find",
            "user = 1 unless user",
            "Bool | Int32 | User",
        ),
        ("unknown", "user = User.new unless user", "~User"),
        ("unknown", "user = User.new unless user.is_a?(User)", "User"),
    ] {
        let source = format!("def read(flag : Bool)\n user = {initial}\n {branch}\n ¦user\nend");
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            format!("user : {expected}"),
            "{source}"
        );
    }
}

#[test]
fn case_subject_assignment_is_visible_without_assuming_truth() {
    for (source, expected) in [
        ("case u = find; when nil; ¦u; end", "u : Nil"),
        ("case (u = find); when User; ¦u; end", "u : User"),
        ("case u = find; when User; true; else; ¦u; end", "u : Nil"),
        ("case u = find; in User; ¦u; in nil; false; end", "u : User"),
        ("case x = value; when User; ¦x; end", "x : User"),
        ("case x = value; when User; x = 3; ¦x; end", "x : Int32"),
    ] {
        let hover = query("hover", source);
        assert_eq!(hover["contents"]["value"], expected, "{source}");
    }
    // A write in the subject is not visible on its own right-hand side.
    assert_eq!(
        query("definition", "case x = ¦x; when User; x; end"),
        json!([])
    );
}

#[test]
fn interrupted_writes_are_visible_but_not_guaranteed() {
    for (body, ty) in [
        ("begin; x = 1; rescue; ¦x; end", "Int32?"),
        ("begin; x = 1; ensure; ¦x; end", "Int32?"),
        ("x = false; begin; x = 1; rescue; ¦x; end", "Bool | Int32"),
        (
            "begin; x = 1; x = false; rescue; ¦x; end",
            "Bool | Int32 | Nil",
        ),
        ("begin; x = 1; rescue x; ¦x; end", "Exception"),
        ("begin; x = 1; rescue; x = true; ¦x; end", "Bool"),
        ("x = 1; rescue; ¦x", "Int32?"),
    ] {
        let source = format!("def read\n {body}\nend");
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            format!("x : {ty}"),
            "{source}"
        );
    }
    let source = "def read\n begin\n  result = yield\n rescue\n  re¦sult\n end\nend";
    assert_eq!(query("definition", source)[0]["range"]["start"]["line"], 3);
}
