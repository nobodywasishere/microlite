//! Untyped getter blocks have an inferred result but no declared signature.
//! Keep a closed module and its consuming class in separate files.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class Hash(K, V)
  def empty? : Bool; end
  def values : Array(V); end
end
module Model
  class Row
    def label : String; end
  end
  module Storage
    getter(rows) { {} of String => Row }
    property(current) do
      Row.new
    end
    getter?(:cached) { false }
  end
  class Box(T)
    getter(entries) { [] of T }
    class_getter(default) { Row.new }
  end
end"#;

fn query(lib: &str, method: &str, body: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":lib}}));
    let source = format!(
        "require \"./lib\"\nclass Store\n include Model::Storage\n def read\n{body}\n end\nend"
    );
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

fn hover(lib: &str, source: &str, expected: &str) {
    let result = query(lib, "hover", source);
    assert_eq!(result["contents"]["value"], expected, "{source}: {result}");
}

#[test]
fn lazy_collections_and_constructors_retain_namespaces_and_generic_arguments() {
    for (expr, ty) in [
        ("rows", "Hash(String, Model::Row)"),
        ("rows.values", "Array(Model::Row)"),
        ("current", "Model::Row"),
        ("cached?", "Bool"),
        ("Model::Box(String).new.entries", "Array(String)"),
        ("Model::Box.default", "Model::Row"),
        ("@rows", "Hash(String, Model::Row)?"),
        ("@current", "Model::Row?"),
    ] {
        hover(
            LIB,
            &format!("copy = {expr}\n co¦py"),
            &format!("copy : {ty}"),
        );
    }
    for (source, line) in [
        ("list = rows\n list.em¦pty?", 1),
        ("item = current\n item.la¦bel", 6),
        ("@ro¦ws", 9),
    ] {
        let value = query(LIB, "definition", source);
        assert_eq!(value.as_array().unwrap().len(), 1, "{source}: {value}");
        assert_eq!(value[0]["uri"], "file:///lib.cr");
        assert_eq!(value[0]["range"]["start"]["line"], line);
    }
}

#[test]
fn inferred_defaults_do_not_restrict_setters_or_override_declared_types() {
    hover(LIB, "self.curr¦ent = 1", "def current=(value)");
    let declared = LIB.replace("getter(rows)", "getter(rows : Hash(String, Bool))");
    hover(
        &declared,
        "copy = rows\n co¦py",
        "copy : Hash(String, Bool)",
    );
    for body in [
        "unknown",
        "return false if skip; [] of Row",
        "|x| x",
        "[] of",
    ] {
        let lib = LIB.replace("{} of String => Row", body);
        assert_eq!(
            query(&lib, "hover", "copy = rows\n co¦py")["contents"]["value"],
            "copy : _",
            "{body}"
        );
    }
}

#[test]
fn lazy_getters_only_replace_nil_and_can_themselves_return_nil() {
    let with_false = LIB.replace("module Storage", "module Storage\n    @current = false");
    hover(&with_false, "v = current\n ¦v", "v : Bool");
    hover(&with_false, "@curr¦ent", "@current : Bool");
    let nil = LIB.replace("Row.new", "nil");
    hover(&nil, "v = current\n ¦v", "v : Nil");
    let existing = nil.replace("module Storage", "module Storage\n    @current = 1");
    hover(&existing, "v = current\n ¦v", "v : Int32");
}
