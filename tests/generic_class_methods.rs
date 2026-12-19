use microlite::Server;
use serde_json::json;

const LIB: &str = r#"class Crate(T)
  def initialize; end

  def self.plain
    Crate(T).new
  end

  def self.via_self
    new
  end

  def self.from(value : T)
    Crate(T).new
  end

  def self.make(& : -> T)
    Crate(T).new
  end

  def self.declared(& : -> T) : Crate(T)
    Crate(T).new
  end

  def self.sized(size : Int32, & : Int32 -> T)
    Crate(T).new
  end

  def get : T
    raise ""
  end
end

class Text
end

BUILT = Crate.sized(2) { |i| Text.new }"#;

fn hover(expression: &str) -> String {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":LIB}}));
    let uri = "file:///main.cr";
    let text = format!("require \"./lib\"\nresult = {expression}\nresult");
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
    let response = server
        .request(json!({"method":"textDocument/hover","id":1,"params":{
            "textDocument":{"uri":uri}, "position":{"line":2,"character":1}
        }}))
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["contents"]["value"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn class_methods_on_an_instantiated_generic_keep_its_arguments() {
    for expression in [
        "Crate(Text).plain",
        "Crate(Text).via_self",
        "Crate(Text).make { Text.new }",
    ] {
        assert_eq!(hover(expression), "result : Crate(Text)", "{expression}");
    }
}

// Crystal binds an uninstantiated generic type's parameters from the
// arguments and block of any class method, not only `new`.
#[test]
fn class_methods_on_an_uninstantiated_generic_bind_its_parameters() {
    for (expression, expected) in [
        ("Crate.from(1)", "Crate(Int32)"),
        ("Crate.make { 1 }", "Crate(Int32)"),
        ("Crate.declared { Text.new }", "Crate(Text)"),
        ("Crate.sized(3) { |i| i }", "Crate(Int32)"),
        ("Crate.make { 1 }.get", "Int32"),
    ] {
        assert_eq!(
            hover(expression),
            format!("result : {expected}"),
            "{expression}"
        );
    }
}

// A summary cannot evaluate the block in a constant's value, which left
// Crate(T). The constant's initializer binds T.
#[test]
fn constants_built_by_a_block_bind_the_generic_parameter() {
    assert_eq!(hover("BUILT"), "result : Crate(Text)");
    assert_eq!(hover("BUILT.get"), "result : Text");
}
