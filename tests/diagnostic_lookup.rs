//! Call diagnostics, inference and navigation share the same overload set.
use microlite::Server;
use serde_json::{Value, json};

fn query(lib: &str, source: &str, method: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///lib.cr","text":lib
    }}));
    let (before, after) = source.split_once('¦').unwrap();
    let uri = "file:///main.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}")
        }}}),
    );
    let reply = server
        .request(json!({"id":1,"method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":uri},"position":{
                "line":1,"character":before.encode_utf16().count()
            }}
        }))
        .unwrap();
    reply["result"].clone()
}

fn check_target(lib: &str, source: &str, expected: Option<u64>) {
    if expected.is_some() {
        assert_eq!(
            query(lib, source, "diagnostic")["items"],
            json!([]),
            "{source}"
        );
    }
    let result = query(lib, source, "definition");
    let lines: Vec<_> = result
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    assert_eq!(
        lines,
        expected.into_iter().collect::<Vec<_>>(),
        "{source}: {result}"
    );
}

#[test]
fn metaclasses_inherit_distinct_overloads_from_implicit_superclasses() {
    let lib = "class Array(T); end
def Object.from_json(string_or_io : String | IO); end
def Object.from_json(string_or_io : String | IO, root : String); end
def Array.from_json(string_or_io, &) : Nil; end";
    for (call, line) in [
        ("Array(Int32).from_¦json(\"[]\")", 1),
        ("Array(Int32).from_¦json(\"{}\", root: \"items\")", 2),
        ("Array(Int32).from_¦json(\"[]\") { |item| item }", 3),
    ] {
        check_target(lib, call, Some(line));
    }
}

#[test]
fn metaclasses_observe_reference_value_and_explicit_parents_but_not_includes() {
    let lib = "def Reference.side; end
def Value.side; end
def Object.shared; end
module M; def self.mixin; end; end
class Base; include M; end
class Child < Base; end
struct Point; end
class Other; def self.shared; end; end";
    for (call, line) in [
        ("Child.si¦de", Some(0)),
        ("Point.si¦de", Some(1)),
        ("Base.sha¦red", Some(2)),
        ("Point.sha¦red", Some(2)),
        ("Other.sha¦red", Some(7)),
        ("Child.mix¦in", None),
        ("M.sh¦ared", None),
        ("Point.new.sh¦ared", None),
    ] {
        check_target(lib, call, line);
    }
}

#[test]
fn implicit_yields_in_method_handlers_select_the_block_overload() {
    for body in [
        "raise \"x\"; rescue; yield 1",
        "1; rescue IO::Error; 0; rescue; yield 1",
        "1; rescue; 0; else; yield 1",
        "1; ensure; yield 1",
        "1; rescue; n = 1; yield n",
        "1; ensure; n = 1; yield n",
        "rescue; yield 1",
        "ensure; yield 1",
    ] {
        let lib = format!("def handle; :plain; end\ndef handle; {body}; end");
        check_target(&lib, "han¦dle()", Some(0));
        check_target(&lib, "han¦dle { |v| v }", Some(1));
        assert_eq!(
            query(&lib, "handle { |v| ¦v }", "hover")["contents"]["value"],
            "v : Int32",
            "{body}"
        );
    }
}

#[test]
fn handler_yields_contribute_to_the_same_input_union_as_the_body() {
    let lib = r#"def handle
  yield 1
rescue
  yield "oops"
else
  yield true
ensure
  yield :done
end"#;
    assert_eq!(
        query(lib, "handle { |v| ¦v }", "hover")["contents"]["value"],
        "v : Bool | Int32 | String | Symbol"
    );
}

#[test]
fn no_argument_yields_and_quoted_keywords_are_distinct() {
    let lib = "def handle; 0; rescue; \"yield\"; end\ndef handle; ensure; yield; end";
    check_target(lib, "han¦dle()", Some(0));
    check_target(lib, "han¦dle { 1 }", Some(1));
}
