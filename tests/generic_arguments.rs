use microlite::Server;
use serde_json::json;

const LIB: &str = r#"module Feed(T); end
class Array(T)
  include Feed(T)
  def +(other : Array(U)) : Array(T | U) forall U; end
  def first : T; end
end
class Item
  def key : Int32; end
end
def unwrap(items : Feed(U)) : U forall U; end
def decode(values : Array(Array(U))) : Array(U) forall U; end
def value(table : Dict(String, U)) : U forall U; end
def both(entry : Pair(U, U)) : U forall U; end
def visit(items : Feed(U), & : U ->) forall U; end
struct Buffer(T, N)
  def self.new(& : Int32 -> T); result = uninitialized self; result; end
end
def copy(src : Buffer(T, N)) forall T, N
  Buffer(T, N).new { |index| src[index] }
end
class Element; end
def make(& : Int32 -> Element) forall Element
  Buffer(Element, 2).new { |i| yield i }
end"#;

fn check(expression: &str, expected: Option<&str>) {
    let value = hover(&format!("result = {expression}\n res¦ult"));
    assert_eq!(
        value.unwrap(),
        format!("result : {}", expected.unwrap_or("_")),
        "{expression}"
    );
}

fn hover(expression: &str) -> Option<String> {
    let (left, right) = expression.split_once('¦').unwrap();
    let mut server = Server::default();
    server
        .request(json!({"method":"microlite/file","params":{"uri":"file:///model.cr","text":LIB}}));
    let uri = "file:///main.cr";
    let text = format!(
        "require \"./model\"\ndef read(items : Array(Item), grid : Array(Array(Item)), table : Dict(String, Item), mixed : Pair(Item, String), buffer : Buffer(UInt8, 2))\n {left}{right}\nend"
    );
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
    let response = server.request(json!({"method":"textDocument/hover","id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":2+left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().len()}
    }})).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["contents"]["value"]
        .as_str()
        .map(str::to_owned)
}

#[test]
fn generic_constructor_receivers_bind_method_type_and_size_variables() {
    check("copy(buffer)", Some("Buffer(UInt8, 2)"));
    check("make { |i| true }", Some("Buffer(Bool, 2)"));
    check("make { |i| missing }", Some("Buffer(_, 2)"));
}

#[test]
fn nested_method_arguments_also_bind_yielded_types() {
    assert_eq!(
        hover("visit(items) { |item| it¦em.key }").as_deref(),
        Some("item : Item")
    );
    assert_eq!(
        hover("visit(mixed) { |item| it¦em.key }").unwrap(),
        "item : _"
    );
}

#[test]
fn applied_parameter_restrictions_supply_method_type_variables() {
    for (expression, ty) in [
        ("[1] + items", "Array(Int32 | Item)"),
        ("[missing] + items", "Array(~Item)"),
        ("unwrap(items)", "Item"),
        ("decode(values: grid).first.key", "Int32"),
        ("value(table)", "Item"),
        ("unwrap(if flag; [1]; else; items; end)", "Int32 | Item"),
    ] {
        check(expression, Some(ty));
    }
}

#[test]
fn mismatched_and_conflicting_arguments_do_not_bind_a_method_variable() {
    for expr in [
        "unwrap(1)",
        "value({1 => true})",
        "both(mixed)",
        "value(mixed)",
    ] {
        check(expr, None);
    }
}
