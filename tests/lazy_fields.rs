//! Lazy field defaults from a closed base class can supply methods on a
//! reopened or derived class, without overriding explicit declarations.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class Object
  def try(&); yield self; end
end
struct Nil
  def try(&block); self; end
end
class Array(T)
  def first? : T?; end
end
module Model
  class Item
    def doc : String; end
  end
  class Base
    def add(item)
      rows = @rows ||= [] of Item
      rows << item
    end
  end
end"#;

fn query(lib: &str, method: &str, body: &str) -> Value {
    let mut server = Server::default();
    server.index_source("file:///model.cr", Some(lib), None);
    let (left, right) = body.split_once('¦').unwrap();
    let uri = "file:///view.cr";
    let source = format!(
        "require \"./model\"\nclass Child < Model::Base\n def read\n{left}{right}\n end\nend"
    );
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":source
        }}}),
    );
    let response = server.request(json!({"id":1, "method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri}, "position":{"line":3, "character":left.encode_utf16().count()}
    }})).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn an_inherited_lazy_field_can_be_read_before_its_first_write() {
    for (source, line) in [
        ("@ro¦ws", 15),
        ("@rows.try(&.fir¦st?).try(&.doc)", 7),
        ("@rows.try(&.first?).try &.do¦c", 11),
    ] {
        let value = query(LIB, "definition", source);
        assert_eq!(value.as_array().unwrap().len(), 1, "{source}: {value}");
        assert_eq!(value[0]["uri"], "file:///model.cr", "{source}");
        assert_eq!(value[0]["range"]["start"]["line"], line, "{source}");
    }
    let hover = query(LIB, "hover", "@ro¦ws");
    assert_eq!(hover["contents"]["value"], "@rows : Array(Model::Item)?");
    let hover = query(
        LIB,
        "hover",
        "value = @rows.try(&.first?).try(&.doc); va¦lue",
    );
    assert_eq!(hover["contents"]["value"], "value : String?");
}

#[test]
fn eager_defaults_and_restrictions_take_precedence_but_nil_allows_lazy_writes() {
    for (extra, expected) in [
        ("@rows : String?", "String?"),
        ("@rows = 42", "Int32"),
        ("def initialize; @rows = nil; end", "Array(Model::Item)?"),
        (
            "def initialize; @rows = unknown; end",
            "~Array(Model::Item)",
        ),
        (
            "def change; @rows ||= 42; end",
            "Array(Model::Item) | Int32 | Nil",
        ),
    ] {
        let lib = format!("{LIB}\nclass Model::Base\n {extra}\nend");
        let value = query(&lib, "hover", "@ro¦ws");
        assert_eq!(
            value["contents"]["value"],
            format!("@rows : {expected}"),
            "{extra}"
        );
    }
    for (variant, targets) in [
        (LIB.replace("def add", "def self.add"), 0),
        (LIB.replace("||=", "&&="), 1),
        (
            LIB.replace(
                "rows = @rows ||= [] of Item",
                "with_api { @rows ||= [] of Item }",
            ),
            1,
        ),
    ] {
        let found = query(&variant, "definition", "@ro¦ws");
        assert_eq!(found.as_array().unwrap().len(), targets, "{variant}");
    }
}

#[test]
fn editing_a_method_can_add_and_remove_a_lazy_field_read_by_another_method() {
    let uri = "file:///box.cr";
    let source = "class Box\n  def value\n    1\n  end\n  def read\n    @memo\n  end\nend\n";
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":source
        }}}),
    );
    let hover = |server: &mut Server| {
        let reply = server
            .request(json!({"id":1,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":5,"character":6}
            }}))
            .unwrap();
        reply["result"]["contents"]["value"].clone()
    };
    let before = hover(&mut server);
    for (version, body, expected) in [
        (2, "@memo ||= 1", json!("@memo : Int32?")),
        (3, "@memo ||= true", json!("@memo : Bool?")),
        (4, "1", before),
    ] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":version},
            "contentChanges":[{"text":source.replace('1', body)}]
        }}));
        assert_eq!(hover(&mut server), expected, "{body}");
    }
}

#[test]
fn a_field_read_keeps_its_storage_type_after_a_write() {
    let lib = "class First; end\nclass Second; end\nclass Third; end\nclass Model::Base\n def initialize; @value = nil; end\n def value=(input : Third); @value = input; end\n def load; @value ||= if flag; First.new; else; Second.new; end; end\n def find; if flag; @item ||= First.new; else; @item ||= First.new; end; end\nend";
    for (expr, ty) in [
        ("@it¦em", "@item : First?"),
        ("@item ||= First.new; @it¦em", "@item : First?"),
        ("@item ||= First.new; @item = nil; @it¦em", "@item : First?"),
        ("@val¦ue", "@value : First | Second | Third | Nil"),
        (
            "@value ||= First.new; @val¦ue",
            "@value : First | Second | Third | Nil",
        ),
    ] {
        assert_eq!(query(lib, "hover", expr)["contents"]["value"], ty, "{expr}");
    }
    for expr in ["@it¦em ||= First.new", "@item ||= First.new; @it¦em"] {
        assert_eq!(
            query(lib, "typeDefinition", expr)[0]["range"]["start"]["line"],
            0
        );
    }
}
