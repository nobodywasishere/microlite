//! Follow a block input only when the indexed overloads agree on the original receiver.
use microlite::Server;
use serde_json::{Value, json};

const PROVIDERS: &str = r#"class Object
  def inspect_with(&); yield self; end
end
struct Nil
  def inspect_with(&skip); self; end
end
class Record
  def attach(value : String); end
  def child : Piece; end
end
class Piece
  def number; end
end"#;

fn query(lib: &str, body: &str, feature: &str) -> Value {
    let mut server = Server::default();
    let (before, after) = body.split_once('¦').unwrap();
    let uri = "file:///app.cr";
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///providers.cr","text":lib
    }}));
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{
        "uri":uri,"version":1,"text":format!("require \"./providers\"\ndef render(value)\n{before}{after}\nend")
    }}}));
    let result = server
        .request(
            json!({"id":1,"method":format!("textDocument/{feature}"), "params":{
                "textDocument":{"uri":uri}, "position":{"line":2+before.matches('\n').count(),
                "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
            }}),
        )
        .unwrap();
    assert!(result.get("error").is_none(), "{body}: {result}");
    result["result"].clone()
}

#[test]
fn self_yields_carry_shorthand_and_explicit_sends_back_to_the_binding() {
    for body in [
        r#"value.inspect_with &.att¦ach("hi")"#,
        r#"value.inspect_with(&.att¦ach("hi"))"#,
        r#"value.inspect_with { |item| item.att¦ach("hi") }"#,
        r#"value.inspect_with { |item| copy = item; copy.att¦ach("hi") }"#,
        r#"value.inspect_with { |item| item.inspect_with &.att¦ach("hi") }"#,
        r#"value.inspect_with(&.inspect_with &.att¦ach("hi"))"#,
    ] {
        let locations = query(PROVIDERS, body, "definition");
        assert_eq!(
            locations.as_array().unwrap().len(),
            1,
            "{body}: {locations}"
        );
        assert_eq!(
            locations[0]["range"]["start"]["line"], 7,
            "{body}: {locations}"
        );
        let binding = format!("{}\nval¦ue", body.replace("¦", ""));
        let hover = query(PROVIDERS, &binding, "hover");
        assert_eq!(
            hover["contents"]["value"], "value : ~Record",
            "{body}: {hover}"
        );
    }
    let hover = query(PROVIDERS, "va¦lue.inspect_with &.child.number", "hover");
    assert_eq!(hover["contents"]["value"], "value : ~Record", "{hover}");
}

#[test]
fn conflicting_yields_do_not_authorize_an_inference() {
    for variant in [
        "yield self; yield Record.new",
        "yield Record.new",
        "yield self, self",
        "yield *values",
        "yield unknown",
    ] {
        let lib = PROVIDERS.replace("yield self", variant);
        let hover = query(&lib, r#"va¦lue.inspect_with &.attach("hi")"#, "hover");
        assert_ne!(
            hover["contents"]["value"], "value : ~Record",
            "{variant}: {hover}"
        );
    }
    for body in [
        r#"va¦lue.inspect_with { |item| item = next_item; item.attach("hi") }"#,
        r#"va¦lue.inspect_with { |item| others.each { |item| item.attach("hi") } }"#,
        r#"va¦lue.inspect_with { |item, other| other.attach("hi") }"#,
        r#"va¦lue.inspect_with { |item| if item.is_a?(Record); item.attach("hi"); end }"#,
        r#"va¦lue.inspect_with &.attach(false)"#,
        r#"va¦lue.inspect_with(&handler)"#,
    ] {
        let hover = query(PROVIDERS, body, "hover");
        assert_ne!(
            hover["contents"]["value"], "value : ~Record",
            "{body}: {hover}"
        );
    }
}

#[test]
fn block_annotations_and_overload_shape_determine_forwarding() {
    let declared = PROVIDERS.replace("inspect_with(&); yield self;", "inspect_with(& : self ->);");
    let body = r#"va¦lue.inspect_with &.attach("hi")"#;
    let other = format!("{declared}\nclass Other; def inspect_with(n, &); yield 1; end; end");
    let hover = query(&other, body, "hover");
    assert_eq!(hover["contents"]["value"], "value : ~Record", "{hover}");
    let ambiguous = other.replace("inspect_with(n, &)", "inspect_with(&)");
    let hover = query(&ambiguous, body, "hover");
    assert_ne!(hover["contents"]["value"], "value : ~Record", "{hover}");
}
