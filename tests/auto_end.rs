//! Exercise the same after-Enter request as VS Code, using unsaved text.
use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///src/example.cr";

fn suggest(uri: &str, marked: &str, options: Value) -> Value {
    let mut server = Server::default();
    let (before, after) = marked.split_once('¦').unwrap();
    let position = json!({
        "line":before.matches('\n').count(),
        "character":before.rsplit('\n').next().unwrap().encode_utf16().count()
    });
    server.request(json!({"method":"textDocument/didOpen", "params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("{before}{after}")}
    }}));
    let mut reply = server
        .request(
            json!({"id":1,"method":"textDocument/onTypeFormatting", "params":{
                "textDocument":{"uri":uri},"position":position,"ch":"\n","options":options
            }}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    if reply["result"].is_null() {
        return Value::Null;
    }
    assert_eq!(reply["result"].as_array().unwrap().len(), 1);
    reply["result"][0].take()
}

fn edit(marked: &str) -> Value {
    suggest(URI, marked, json!({"insertSpaces":true,"tabSize":2}))
}

#[test]
fn complete_headers_close_at_eof() {
    for header in [
        "def foo",
        "def foo(name = \"🐈\")",
        "private def self.lookup(id : Int32) : User?",
        "protected def []=(key, value)",
        "def map(x : T) : T forall T",
        "def sum(\n  x : Int32,\n  y : Int32,\n) : Int32",
        "class Box",
        "abstract class Box(T) < Base(T)",
        "module A::B",
        "private struct Empty",
        "enum Kind : UInt8",
        "macro make(name)",
        "if ok?",
        "unless obj.nil?",
        "until done",
        "while i < 3",
        "begin",
        "case value",
        "select",
        "items.each do",
        "list.map do |item, i|",
        "x = if cond",
        "value = begin",
        "text = String.build do |io|",
    ] {
        let here = json!({"line":header.lines().count(),"character":0});
        assert_eq!(
            edit(&format!("{header}\n¦")),
            json!({
                "range":{"start":here,"end":here},"newText":"  \nend"
            }),
            "{header}"
        );
    }
}

#[test]
fn replaces_editor_indentation_with_one_body_level_and_matches_line_endings() {
    assert_eq!(
        suggest(
            URI,
            "# 🚀\r\nmodule A\r\n\tdef f\r\n\t¦\r\nend",
            json!({"insertSpaces":false,"tabSize":4})
        ),
        json!({"range":{"start":{"line":3,"character":0},"end":{"line":3,"character":1}},"newText":"\t\t\r\n\tend"})
    );
    assert_eq!(
        suggest(
            URI,
            "class Example\n    def display\n        ¦\nend\n",
            json!({"insertSpaces":true,"tabSize":4})
        ),
        json!({"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":8}},"newText":"        \n    end"})
    );
}

#[test]
fn leaves_the_outer_terminator_and_following_siblings_in_place() {
    for (source, insertion) in [
        ("class Box\n  def size\n  ¦\nend", "    \n  end"),
        ("class Box\n  def size\n  ¦\nend\n", "    \n  end"),
        (
            "module A\n  class B\n    def c\n¦\n  end\nend\n",
            "      \n    end",
        ),
        (
            "module A\n  class B\n  ¦\n  class C\n  end\nend",
            "    \n  end",
        ),
        (
            "class B\n  def foo\n¦\n  private def bar\n  end\nend\n",
            "    \n  end",
        ),
        ("def find\n  if ok\n  ¦\nend", "    \n  end"),
        ("def find\n  list.each do |x|\n  ¦\nend\n", "    \n  end"),
        ("class Foo\n¦\nclass Bar\nend\n", "  \nend"),
        ("def foo\n¦\nanswer = 42\n", "  \nend"),
        ("class Foo\n  def foo\n¦", "    \n  end"),
    ] {
        assert_eq!(edit(source)["newText"], insertion, "{source:?}");
    }
}

#[test]
fn never_duplicates_a_closer_or_detaches_a_body() {
    for source in [
        "bad(\nprivate def f\n¦\nend\nclass Foo",
        "bad(\nitems.each do |x|\n¦\nend\nfoo(",
        "bad(\nclass Outer\n  while i < 3\n  ¦\n  end\nend\nif x =",
        "def finished\n¦\nend",
        "class Foo\n¦\n  def bar\n  end\nend\n",
        "class Outer\n  def already_closed\n  ¦\n  end\n",
        "class Outer\n  def already_closed\n  ¦\n  end\nend\nbroken(",
        "def a\n  if cond\n  ¦\n  end\n",
        "class Outer\n  def x\n  ¦\n end",
        "class Outer\ndef unclear\n¦\nend",
        "def f\n¦\n  puts 123",
        "def f\n¦\n\n  # body",
        "class A\n  def x\n  ¦\n    puts 1\nend",
        "def f\n  do_work\n  ¦",
        "def f\n  # doc\n  ¦",
        "def f\n\n¦",
        "if cond\n  x\n  ¦",
        "if cond\nelse\n¦",
        "class A\n  def f\n  ¦\nend\nend\nbroken(",
        "class A\n  def f\n    ¦\n  end\nend\nbroken(",
        "if cond\n¦\nelse\n",
        "if cond\n¦\n# comment\nelsif ok\n",
        "case choice\n¦\nwhen 1\n",
        "def f\n¦\nrescue\n",
        "begin\n¦\nensure\n",
        "def f\n  if cond\n  ¦\n  else\nend\n",
        "def f\nrescue\n¦",
        "case value\nwhen 1\n¦",
        "things.each do\n  use\n  ¦",
    ] {
        assert_eq!(edit(source), Value::Null, "{source:?}");
    }
}

#[test]
fn ignores_partial_signatures_non_headers_and_embedded_text() {
    for source in [
        "def\n¦",
        "def foo(\n¦",
        "def f(x : String\n¦",
        "def x : \n¦",
        "def self.\n¦",
        "class\n¦",
        "class Box(\n¦",
        "class Foo <\n¦",
        "def bad; x\n¦",
        "def x\n¦rest",
        "if\n¦",
        "if obj.\n¦",
        "if foo &&\n¦",
        "x if cond\n¦",
        "a unless b\n¦",
        "list.map do |x\n¦",
        "abstract def run\n¦",
        "abstract class Base\n  abstract def run\n  ¦",
        "lib LibC\n  fun puts(str : UInt8*)\n  ¦",
        "fun exit(code : Int32)\n¦",
        "lib LibC\n¦",
        "# def foo\n¦",
        "text = \"def foo\n¦",
        "text = <<-HERE\nclass X\n¦\nHERE",
        "macro method\n  def foo\n  ¦",
        "{% if debug %}\n¦",
        "before\n¦",
        "¦",
    ] {
        assert_eq!(edit(source), Value::Null, "{source:?}");
    }
    assert_eq!(
        suggest(
            "file:///src/view.ecr",
            "<% if cond\n¦",
            json!({"insertSpaces":true,"tabSize":2})
        ),
        Value::Null
    );
}

#[test]
fn a_preview_never_changes_the_open_document_and_rechecks_current_text() {
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":URI,"version":1,"text":"def foo\n"}
    }}));
    let request = json!({"id":1,"method":"textDocument/onTypeFormatting","params":{
        "textDocument":{"uri":URI},"position":{"line":1,"character":0},
        "ch":"\n","options":{"insertSpaces":true,"tabSize":2}
    }});
    for _ in 0..2 {
        assert_eq!(
            server.request(request.clone()).unwrap()["result"][0]["newText"],
            "  \nend"
        );
    }
    for (version, text) in [(2, "def foo\n  \nend"), (3, "def foo\n")] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":URI,"version":version},"contentChanges":[{"text":text}]
        }}));
        let reply = server.request(request.clone()).unwrap();
        if version == 2 {
            assert_eq!(reply["result"], Value::Null);
        } else {
            assert_eq!(reply["result"][0]["newText"], "  \nend");
        }
    }
}

#[test]
fn advertises_only_newline_and_ignores_other_triggers() {
    let mut server = Server::default();
    let init = server
        .request(json!({"id":0,"method":"initialize","params":{}}))
        .unwrap();
    assert_eq!(
        init["result"]["capabilities"]["documentOnTypeFormattingProvider"],
        json!({"firstTriggerCharacter":"\n"})
    );
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":URI,"version":1,"text":"def foo\n"}
    }}));
    let reply = server
        .request(
            json!({"id":1,"method":"textDocument/onTypeFormatting","params":{
                "textDocument":{"uri":URI},"position":{"line":1,"character":0},"ch":";",
                "options":{"insertSpaces":true,"tabSize":2}
            }}),
        )
        .unwrap();
    assert_eq!(reply.get("result"), Some(&Value::Null));
}
