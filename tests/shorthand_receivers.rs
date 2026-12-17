//! A shorthand can receive a block of its own. Each &. starts at the
//! first argument yielded to *that* block, including inside uncalled code.
use serde_json::{Value, json};
use uvite::Server;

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
end"#;

fn query(method: &str, body: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"uvite/file","params":{"uri":"file:///model.cr","text":LIB}}));
    let source = format!(
        "require \"./model\"\nclass Child\n def read(items : Array(Model::Item)?)\n {body}\n end\nend"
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
    ] {
        let value = query("hover", &format!("value = {expression}\n va¦lue"));
        assert_eq!(
            value["contents"]["value"], expected,
            "{expression}: {value}"
        );
    }
}
