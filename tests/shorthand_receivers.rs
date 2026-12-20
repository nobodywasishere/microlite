//! A shorthand can receive a block of its own. Each &. starts at the
//! first argument yielded to *that* block, including inside uncalled code.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class Object
  def try(&); yield self; end
end
struct Nil
  def try(&block); self; end
end
class Array(T)
  def each(& : T ->); end
  def any?(& : T ->) : Bool; end
  def first? : T?; end
end
module Model
  class Item
    def doc : String; end
    def pick(i : Int) : Item; end
    private def hidden; end
  end
end
class Array(T)
  def [](i : Int) : T; end
  def []?(i : Int) : T?; end
end
class Shelf
  def items : Array(Model::Item); end
end"#;

fn query(method: &str, body: &str) -> Value {
    let mut server = Server::default();
    server
        .request(json!({"method":"microlite/file","params":{"uri":"file:///model.cr","text":LIB}}));
    let source = format!(
        "require \"./model\"\nclass Child\n def read(items : Array(Model::Item)?, shelf : Shelf?)\n {body}\n end\nend"
    );
    let (prefix, suffix) = source.split_once('¦').unwrap();
    let uri = "file:///view.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":format!("{prefix}{suffix}")
        }}}),
    );
    let response = server
        .request(
            json!({"id":1, "method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":uri}, "position":{
                    "line":prefix.matches('\n').count(),
                    "character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()
                }
            }}),
        )
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

fn definition(source: &str, line: usize) {
    let value = query("definition", source);
    assert_eq!(value.as_array().unwrap().len(), 1, "{source}: {value}");
    assert_eq!(value[0]["uri"], "file:///model.cr", "{source}");
    assert_eq!(value[0]["range"]["start"]["line"], line, "{source}");
}

#[test]
fn nested_shorthand_starts_at_the_inner_yield() {
    for source in [
        "items.try &.each &.do¦c",
        "items.try(&.any?(&.do¦c))",
        "items.try &.first?.try &.do¦c",
        "items.try(&.first?).try(&.do¦c)",
        "items.try(&.first?).try &.pick(1).do¦c",
    ] {
        definition(source, 13);
    }
    for source in [
        "items.try &.each &.hi¦dden",
        "items.try(&.first?).try &.pick.do¦c",
        "items.try(&.first?).try &.pick(1, 2).do¦c",
        "items.try &.each &.fi¦rst?",
        "unknown.try &.each &.do¦c",
    ] {
        assert_eq!(query("definition", source), json!([]), "{source}");
    }
}

#[test]
fn nested_shorthand_propagates_the_inner_result() {
    for (expression, expected) in [
        ("items.try &.first?.try &.doc", "value : String?"),
        ("items.try(&.any?(&.doc))", "value : Bool?"),
        (
            "items.try(&.first?.as?(Model::Item))",
            "value : Model::Item?",
        ),
        ("items.try &.first?.as(Model::Item).doc", "value : String?"),
    ] {
        let value = query("hover", &format!("value = {expression}\n va¦lue"));
        assert_eq!(
            value["contents"]["value"], expected,
            "{expression}: {value}"
        );
    }
}

#[test]
fn shorthand_indexes_keep_the_yielded_receiver_and_optional_result() {
    for expression in [
        "items.try(&.[0]?).try(&.do¦c)",
        "items.try &.[0]?.try &.do¦c",
        "items.try &.[0].do¦c",
        "shelf.try &.items[0]?.try &.do¦c",
        "shelf.try &.items[0].do¦c",
        "Shelf.new.items[0]?.try &.do¦c",
        "Shelf.new.items[0].do¦c",
    ] {
        definition(expression, 13);
    }
    for expression in ["items.try &.[0]?.do¦c", "shelf.try &.items[0]?.do¦c"] {
        assert_eq!(query("definition", expression), json!([]), "{expression}");
    }
    for base in ["items.try &.", "shelf.try &.items", "Shelf.new.items"] {
        definition(&format!("{base}¦[0]"), 19);
        definition(&format!("{base}¦[0]?"), 20);
    }
    for expression in ["items.try &.[0]?", "shelf.try &.items[0]?"] {
        let value = query("hover", &format!("value = {expression}\n va¦lue"));
        assert_eq!(
            value["contents"]["value"], "value : Model::Item?",
            "{expression}: {value}"
        );
    }
}
