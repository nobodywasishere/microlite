//! Rename must preserve Crystal's call and binding semantics.
use serde_json::{Value, json};
use uvite::Server;

const MAIN: &str = "file:///app/main.cr";

fn rename(source: &str, importer: &str, name: &str) -> Value {
    let (before, after) = source.split_once('¦').unwrap();
    let mut server = Server::default();
    server.request(
        json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}),
    );
    if !importer.is_empty() {
        server.request(
            json!({"method":"uvite/file","params":{"uri":"file:///app/consumer.cr",
                "text":format!("require \"./main\"\n{importer}")
            }}),
        );
    }
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":MAIN, "version":2, "text":format!("{before}{after}")
        }}}),
    );
    let line = before.matches('\n').count();
    let character = before.rsplit('\n').next().unwrap().encode_utf16().count();
    server.request(json!({"id":1,"method":"textDocument/rename","params":{
        "textDocument":{"uri":MAIN},"position":{"line":line,"character":character},"newName":name
    }})).unwrap()
}

#[test]
fn only_callable_parameter_lists_can_have_external_labels() {
    for (source, expected) in [
        (
            "[1].each { |x¦| puts x }",
            "[1].each { |value| puts value }",
        ),
        (
            "[1].each do |x¦|; puts x; end",
            "[1].each do |value|; puts value; end",
        ),
        (
            "p = ->(x¦ : Int32) { x + 1 }",
            "p = ->(value : Int32) { value + 1 }",
        ),
        (
            "def run(x¦ : Int32); x; end; run(x: 1)",
            "def run(x value : Int32); value; end; run(x: 1)",
        ),
        (
            "def run(size x¦); x; end; run(size: 1)",
            "def run(size value); value; end; run(size: 1)",
        ),
    ] {
        let reply = rename(source, "", "value");
        let edits = &reply["result"]["documentChanges"][0]["edits"];
        let mut actual = source.replace('¦', "");
        let mut edits = edits
            .as_array()
            .unwrap_or_else(|| panic!("{source} {reply}"))
            .clone();
        edits.sort_by_key(|edit| edit["range"]["start"]["character"].as_u64());
        for edit in edits.iter().rev() {
            let start = edit["range"]["start"]["character"].as_u64().unwrap() as usize;
            let end = edit["range"]["end"]["character"].as_u64().unwrap() as usize;
            actual.replace_range(start..end, edit["newText"].as_str().unwrap());
        }
        assert_eq!(actual, expected);
    }
}
