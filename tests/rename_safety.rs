//! Rename must preserve Crystal's call and binding semantics.
use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";

fn rename(source: &str, importer: &str, name: &str) -> Value {
    let (before, after) = source.split_once('¦').unwrap();
    let mut server = Server::default();
    server.request(
        json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}),
    );
    if !importer.is_empty() {
        server.request(
            json!({"method":"microlite/file","params":{"uri":"file:///app/consumer.cr",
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

fn refused(source: &str, importer: &str, name: &str) {
    let reply = rename(source, importer, name);
    assert_eq!(
        reply["error"]["code"], -32803,
        "{source} {importer} => {name}: {reply}"
    );
    assert!(reply.get("result").is_none());
}

#[test]
fn refuse_to_split_overrides_and_mixed_in_methods_even_without_direct_calls() {
    for (source, importer) in [
        (
            "class Base; def wo¦rk; 1; end; end\nclass Child < Base; def work; super; end; end",
            "",
        ),
        (
            "class Base; def work; 1; end; end\nclass Child < Base; def wo¦rk; super; end; end",
            "",
        ),
        (
            "class Base; def wo¦rk; 1; end; end",
            "class Child < Base; def work; super; end; end",
        ),
        (
            "module M; def wo¦rk; 1; end; end",
            "class Child; include M; def work; super; end; end",
        ),
        (
            "module M; def wo¦rk; 1; end; end",
            "class Child; extend M; def self.work; super; end; end",
        ),
        (
            "module M; def task; end; end\nclass Child; extend M; def self.wo¦rk; end; end",
            "",
        ),
        (
            "class Base; def self.wo¦rk; end; end",
            "class Child < Base; def self.work; super; end; end",
        ),
        (
            "class Base; def wo¦rk; 1; end; end",
            "class Child < Base; def task; 2; end; end",
        ),
        (
            "class Base; def task; 2; end; end\nclass Child < Base; def wo¦rk; 1; end; end",
            "",
        ),
    ] {
        refused(source, importer, "task");
    }
}

#[test]
fn refuse_getter_only_renames_that_can_break_compound_assignment() {
    refused(
        "class Item; def cost¦; 1; end; def cost=(value); end; end\nx = Item.new\nx.cost += 1",
        "",
        "price",
    );
    refused(
        "class Item; def cost¦; 1; end; end",
        "class Item; def cost=(value); end; end",
        "price",
    );
}

#[test]
fn downstream_declarations_cannot_capture_a_renamed_symbol() {
    refused("class Fo¦o; end", "class Bar; end\nFoo.new", "Bar");
    refused(
        "class A; def run¦; end; end",
        "class A; def run(name); end; end",
        "execute",
    );
    refused(
        "class A; def run¦; end; end",
        "class A; def execute; end; end",
        "execute",
    );
}

#[test]
fn inherited_calls_without_overrides_and_unrelated_names_are_safe() {
    let result = rename(
        "class Base; def wo¦rk; end; end",
        "class Child < Base; end\nclass Other; def work; 1; end; def task; 2; end; end\nChild.new.work\nOther.new.work",
        "task",
    );
    let changes = result["result"]["documentChanges"]
        .as_array()
        .unwrap_or_else(|| panic!("{result}"));
    assert_eq!(changes.len(), 2);
    for change in changes {
        assert_eq!(change["edits"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn qualified_reopenings_and_name_conflicts_in_downstream_files_are_not_split() {
    let source = "module Catalog; class Po¦st; end; end";
    for importer in [
        "class Catalog::Post; end",
        "class Catalog::Item; end",
        "module Catalog::Item; end",
        "Catalog::Item = 1",
    ] {
        refused(source, importer, "Item");
    }
    refused(
        "module Catalog; end\nclass Catalog::Po¦st; end",
        "module Catalog; class Post; end; end",
        "Item",
    );
}
