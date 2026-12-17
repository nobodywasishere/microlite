//! Declared type diagnostics use evidence in this buffer, including uncalled methods.
use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///app/main.cr";

fn open(source: &str) -> Server {
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":URI,"version":1,"text":source}
    }}));
    server
}

fn issues(server: &mut Server) -> Vec<Value> {
    server
        .request(json!({"id":1,"method":"textDocument/diagnostic",
        "params":{"textDocument":{"uri":URI}}}))
        .unwrap()["result"]["items"]
        .as_array()
        .unwrap()
        .clone()
}

fn check(marked: &str, expected: &str, actual: &str) {
    let (before, rest) = marked.split_once('«').unwrap();
    let (value, after) = rest.split_once('»').unwrap();
    let items = issues(&mut open(&format!("{before}{value}{after}")));
    assert_eq!(items.len(), 1, "{marked}: {items:?}");
    let issue = &items[0];
    assert_eq!(issue["code"], "type-mismatch", "{marked}: {issue}");
    let message = issue["message"].as_str().unwrap();
    assert!(
        message.contains(expected) && message.contains(actual),
        "{marked}: {message}"
    );
    let line = before.matches('\n').count();
    let start = before.rsplit('\n').next().unwrap().encode_utf16().count();
    assert_eq!(
        issue["range"],
        json!({
            "start":{"line":line,"character":start},
            "end":{"line":line,"character":start + value.encode_utf16().count()}
        }),
        "{marked}"
    );
}

fn clean(source: &str) {
    let items = issues(&mut open(source));
    assert!(items.is_empty(), "{source}: {items:?}");
}

#[test]
fn explicit_initializers_highlight_the_incompatible_literal() {
    check("\"💎\"; n : String = «1»", "String", "Int32");
    check("value : Int32 = «\"no\"»", "Int32", "String");
    check("flag : String | Bool = «1»", "String | Bool", "Int32");
    check("key : Symbol = «false»", "Symbol", "Bool");
    check("count : Int32 = «nil»", "Int32", "Nil");
    check("flag : Nil = «1»", "Nil", "Int32");
    check("X : String = «true»", "String", "Bool");
    check(
        "class A\n  @count : Int32 = «\"none\"»\nend",
        "Int32",
        "String",
    );
    check(
        "class A; @@count : Int32 = «\"none\"»; end",
        "Int32",
        "String",
    );
}

#[test]
fn declarations_are_checked_without_callers_or_an_entrypoint() {
    check("def f; x : Bool = «1»; end", "Bool", "Int32");
    check("def f : Int32; «'x'»; end", "Int32", "Char");
    check("def f : Int64; «1»; end", "Int64", "Int32");
    check("def f : Int64?; return «1»; end", "Int64?", "Int32");
    check("def f : Float32; «0.0»; end", "Float32", "Float64");
    check(
        "def f(flag : Bool) : Int32\n if flag\n  return «\"x\"»\n end\n 1\nend",
        "Int32",
        "String",
    );
    check(
        "def f : Int32; 1; rescue; «\"abc\"»; end",
        "Int32",
        "String",
    );
    check(
        "def f : String; [1].each { return «false» }; \"ok\"; end",
        "String",
        "Bool",
    );
}

#[test]
fn initializers_allow_literal_conversion_and_returns_respect_flow() {
    for source in [
        "x : Int64 = 1_i32",
        "x : Int64? = 1",
        "x : String | Int64 = 1",
        "x : Float32 = 1.5",
        "x : Float32 = 1",
        "x : String? = nil",
        "X : Int64 = 1",
        "class A; @x : UInt32 = 0; end",
        "enum Color; Red; end; c : Color = :red",
        "def f : Nil; return 1; end",
        "def f : Void; false; end",
        "def f : String; return \"x\"; 1; end",
        "def f : String; \"hi\"; ensure; 1; end",
        "def f : Int64; x : Int64; x = 1; end",
        "def f : Int32; p = ->{ return \"x\" }; 1; end",
        "def f : Char?; nil; end",
        "def f : Int32; raise \"oops\"; end",
        "class A; def initialize(@x : Int32) : Int32; end; end",
    ] {
        clean(source);
    }
}

#[test]
fn scoped_names_can_shadow_the_builtin_spelling() {
    for source in [
        "private alias String = Int32; x : String = 1",
        "class A; alias String = Int32; def f : String; 1; end; end",
        "class A; alias String = Int32; end; def A.foo : String; 1; end",
        "class A; alias String = Int32; end; A::FOO : String = 1",
        "class A; alias String = Int32; end; class B < A; def f : String; 1; end; end",
        "module M; alias String = Int32; end; class A; include M; def f : String; 1; end; end",
        "class A(String); def f : String; 1; end; end",
        "def f(y : String) : String forall String; 1; end",
    ] {
        clean(source);
    }
    check(
        "class A; alias String = Int32; def f : ::String; «1»; end; end",
        "::String",
        "Int32",
    );
}

#[test]
fn macro_arguments_and_discarded_blocks_are_syntax() {
    for source in [
        "macro discard(x); nil; end; discard(name : String = 1)",
        "macro discard(&block); nil; end; discard { x : Int32 = \"x\" }",
        "macro discard(&block); nil; end; def f : Bool; discard { return 1 }; true; end",
        "macro discard(x); nil; end; def f : Bool; discard((return 1)); true; end",
        "def f : Bool; {% if false %} return 1 {% end %}; true; end",
    ] {
        clean(source);
    }
}

#[test]
fn diagnostics_update_with_the_unsaved_buffer() {
    let mut server = open("x : Int32 = \"hello\"");
    assert_eq!(issues(&mut server)[0]["code"], "type-mismatch");
    for (version, text) in [
        (2, "x : Int32 = 1"),
        (3, "x : Int32 = nil"),
        (4, "x : Int32? = nil"),
    ] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":URI,"version":version},"contentChanges":[{"text":text}]
        }}));
        let items = issues(&mut server);
        assert_eq!(items.len(), usize::from(version == 3), "{text}: {items:?}");
    }
}

#[test]
fn unresolved_and_incomplete_code_does_not_create_type_errors() {
    for text in [
        "x : String | Hidden = 1",
        "def f : Int32; value_from_other_file; end",
        "def f : Int32; \"ok\".\nend",
        "x : Bool = \"yes\".",
        "def f : Bool; return 1 + ; end",
    ] {
        let items = issues(&mut open(text));
        assert!(
            items.iter().all(|i| i["code"] != "type-mismatch"),
            "{text}: {items:?}"
        );
    }
}
