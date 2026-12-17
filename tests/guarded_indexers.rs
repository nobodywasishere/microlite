//! A nil receiver and a missing key are independent paths in a closed method.
use serde_json::{Value, json};
use uvite::Server;

const LIB: &str = r#"module Store
  class Entry
    def label : String; end
  end
  class Table
    getter(items) { {} of String => Entry }
    def find(name)
      hit = @items.try &.[name]?
      return hit if hit
      nil
    end
    def get(name)
      items[name]?
    end
    def fetch(name)
      hit = @items.try(&.[name]?)
      return hit if hit
      Entry.new
    end
  end
end"#;

fn query(lib: &str, method: &str, body: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"uvite/file","params":{"uri":"file:///lib.cr","text":lib}}));
    let source = format!("require \"./lib\"\ntable = Store::Table.new\n{body}");
    let (left, right) = source.split_once('¦').unwrap();
    let uri = "file:///view.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":format!("{left}{right}")
        }}}),
    );
    let response = server
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":uri}, "position":{
                    "line":left.matches('\n').count(),
                    "character":left.rsplit('\n').next().unwrap().encode_utf16().count()
                }
            }}),
        )
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

fn result(lib: &str, method: &str, expected: &str) {
    let source = format!("v = table.{method}(\"a\")\n ¦v");
    let value = query(lib, "hover", &source);
    assert_eq!(
        value["contents"]["value"],
        format!("v : {expected}"),
        "{source}: {value}"
    );
}

#[test]
fn optional_reads_and_guarded_returns_use_the_receivers_collection_type() {
    for method in ["get", "find"] {
        result(LIB, method, "Store::Entry?");
        let source = format!("v = table.{method}(\"a\")\n v.la¦bel");
        assert_eq!(query(LIB, "definition", &source), json!([]));
        let guarded = source.replace("\n v.", "\n if v\n v.") + "\n end";
        let value = query(LIB, "definition", &guarded);
        assert_eq!(value[0]["uri"], "file:///lib.cr", "{guarded}: {value}");
        assert_eq!(value[0]["range"]["start"]["line"], 2);
    }
    result(LIB, "fetch", "Store::Entry");
    let via_local = LIB.replace("items[name]?", "copy = items[name]?; copy");
    result(&via_local, "get", "Store::Entry?");
}

#[test]
fn optional_indexers_dispatch_independently_of_their_raising_sibling() {
    let lib = LIB.replace(
        "getter(items) { {} of String => Entry }",
        "getter items : Cache",
    ) + "\nclass Cache\n def [](name) : String; end\n def []?(name) : Bool; end\n def []?(start, count) : Int32; end\nend";
    result(&lib, "get", "Bool");
    result(
        &lib.replace("items[name]?", "items[name, 2]?"),
        "get",
        "Int32",
    );
    result(&lib.replace("items[name]?", "items[name]"), "get", "String");
}

#[test]
fn guarded_locals_cannot_use_a_shadowed_getter_or_a_different_write() {
    for body in [
        "items = unknown\n      hit = items[name]?",
        "hit = @items.try &.[name]?\n      hit = unknown",
        "hit, other = @items.try(&.[name]?), 1",
    ] {
        let lib = LIB.replace("hit = @items.try &.[name]?", body);
        let source = "v = table.find(\"a\")\nif v\n v.la¦bel\nend";
        assert_eq!(query(&lib, "definition", source), json!([]), "{body}");
    }
}
