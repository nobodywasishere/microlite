//! A nil receiver and a missing key are independent paths in a closed method.
use microlite::Server;
use serde_json::{Value, json};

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
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":lib}}));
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

#[test]
fn closed_calls_can_read_a_member_from_a_forwarded_lookup() {
    let methods = r#"
class Store::Table
  def require_entry(name)
    get(name).not_nil!
  end
  def title(name)
    fetch(name).label
  end
end
"#;
    let lib = LIB.to_owned() + methods;
    result(&lib, "require_entry", "Store::Entry");
    result(&lib, "title", "String");
    let partial = lib.replace("items[name]?", "parent.try(&.get(name)) || items[name]?");
    result(&partial, "require_entry", "~Store::Entry");
    let target = query(
        &partial,
        "definition",
        "row = table.require_entry(\"a\")\n row.la¦bel",
    );
    assert_eq!(target[0]["range"]["start"]["line"], 2);
}

#[test]
fn detached_lookup_shapes_exclude_shadowed_calls_overload_disagreement_and_cycles() {
    for body in [
        "get(name, name).not_nil!",
        "get(*name).not_nil!",
        "::get(name).not_nil!",
        "get = unknown; get(name).not_nil!",
        "require_entry(name).not_nil!",
        "get(unknown).not_nil!\n end\n def get(other : Int) : String?",
        "alternate(name).not_nil!\n end\n def alternate(name); require_entry(name).not_nil!",
    ] {
        let lib =
            format!("{LIB}\nclass Store::Table\n def require_entry(name)\n {body}\n end\nend");
        let target = query(
            &lib,
            "definition",
            "row = table.require_entry(\"a\")\n row.la¦bel",
        );
        assert_eq!(target, json!([]), "{body}");
    }
}

#[test]
fn forwarded_lookup_resolves_the_overload_for_each_concrete_input() {
    let lib = format!(
        "{LIB}\nclass Store::Table\n def require_entry(name)\n get(name).not_nil!\n end\n def get(other : Int) : String?; end\nend"
    );
    result(&lib, "require_entry", "Store::Entry");
    let v = query(&lib, "hover", "v = table.require_entry(1)\n ¦v");
    assert_eq!(v["contents"]["value"], "v : String");
    let target = query(
        &lib,
        "definition",
        "row = table.require_entry(\"a\")\n row.la¦bel",
    );
    assert_eq!(target[0]["range"]["start"]["line"], 2);
}
