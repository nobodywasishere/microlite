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
    query_param(lib, "value", body, feature)
}

fn query_param(lib: &str, param: &str, body: &str, feature: &str) -> Value {
    let mut server = Server::default();
    let (before, after) = body.split_once('¦').unwrap();
    let uri = "file:///app.cr";
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///providers.cr","text":lib
    }}));
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{
        "uri":uri,"version":1,"text":format!("require \"./providers\"\ndef render({param})\n{before}{after}\nend")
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
fn ambiguous_forwarded_reads_keep_common_results_without_inventing_targets() {
    let providers = format!(
        r#"{PROVIDERS}
class Card
  def score : Float64; end
end
class Page
  def score : Float64; end
end"#
    );
    for (param, expected) in [("value", "~Float64"), ("value = nil", "~Float64?")] {
        let query = |body: &str, feature: &str| query_param(&providers, param, body, feature);
        for call in [
            "value.inspect_with(&.sc¦ore)",
            "value.inspect_with &.sc¦ore",
        ] {
            assert_eq!(query(call, "definition"), json!([]));
            assert_eq!(
                query(call, "hover")["contents"]["value"],
                ".score : ~Float64"
            );
            let binding = call.replace("sc¦ore", "score").replace("value", "va¦lue");
            assert_eq!(query(&binding, "hover")["contents"]["value"], "value : _");
            let result = format!("result = {}\nres¦ult", call.replace('¦', ""));
            assert_eq!(
                query(&result, "hover")["contents"]["value"],
                format!("result : {expected}")
            );
        }
    }
    let changed = providers.replace("yield self;", "yield self; false;");
    let body = "result = value.inspect_with(&.score)\nres¦ult";
    let guarded = format!("return unless value\n{body}");
    assert_eq!(
        query_param(&providers, "value = nil", &guarded, "hover")["contents"]["value"],
        "result : ~Float64"
    );
    let fallback = providers.replace("(&skip); self;", "(&skip); false;");
    assert_eq!(
        query_param(&fallback, "value = nil", body, "hover")["contents"]["value"],
        "result : ~(Bool | Float64)"
    );
    assert_eq!(
        query(&changed, body, "hover")["contents"]["value"],
        "result : ~Bool"
    );
    let conflict = providers.replacen("score : Float64", "score : String", 1);
    assert_eq!(
        query(&conflict, body, "hover")["contents"]["value"],
        "result : _"
    );
    let other = providers.replace("yield self;", "yield unknown;");
    assert_eq!(
        query(&other, "value.inspect_with(&.sc¦ore)", "hover"),
        Value::Null
    );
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

#[test]
fn reader_chains_check_the_operations_required_of_a_yielded_element() {
    let providers = r#"class Rows(T)
  def visit(& : T ->); end
end
class Message
  def display(id : Int32); end
end
class Picture
  def display(key : String); end
end
class Messages
  getter rows : Rows(Message)
end
class Pictures
  getter rows : Rows(Picture)
end"#;
    for (body, expected) in [
        (
            "va¦lue.rows.visit { |row| row.display(1) }",
            "value : ~Messages",
        ),
        ("va¦lue.rows.visit(&.display(4))", "value : ~Messages"),
        (
            r#"va¦lue.rows.visit { |row| row.display("x") }"#,
            "value : ~Pictures",
        ),
        (r#"va¦lue.rows.visit &.display("x")"#, "value : ~Pictures"),
    ] {
        let hover = query(providers, body, "hover");
        assert_eq!(hover["contents"]["value"], expected, "{body}: {hover}");
    }
    for body in [
        "va¦lue.rows.visit { |row| row.display(unknown) }",
        "va¦lue.rows.visit { |row| row.display(true) }",
        "va¦lue.rows.visit { |row| others.visit { |row| row.display(2) } }",
        "va¦lue.rows.visit { |row| row = replacement; row.display(2) }",
        "va¦lue.rows.visit { |row| row.display(2) }; value.rows.visit(&.display(\"x\"))",
    ] {
        assert_eq!(
            query(providers, body, "hover")["contents"]["value"],
            "value : _",
            "{body}"
        );
    }
}

#[test]
fn forwarded_shorthand_navigates_to_an_agreed_origin_only() {
    let providers = format!(
        r#"{PROVIDERS}
module Stream
  def probe(&); yield 1; end
end
class Column
  include Stream
  def clear; end
end
class Drawer
  include Stream
  def clear; end
end
class Other
  def probe(&); yield "other"; end
end"#
    );
    let body = "value.inspect_with &.clear\nvalue.inspect_with &.pr¦obe { }";
    let jump = query(&providers, body, "definition");
    assert_eq!(jump.as_array().unwrap().len(), 1, "{jump}");
    assert_eq!(jump[0]["range"]["start"]["line"], 14, "{jump}");
    let repeated = format!("value.inspect_with &.probe {{ }}\n{body}");
    assert_eq!(query(&providers, &repeated, "definition"), jump);
    let changed = format!("{providers}\nclass Drawer; def probe(&); yield 2; end; end");
    assert_eq!(query(&changed, body, "definition"), json!([]));
    assert_eq!(
        query(
            &providers,
            &body.replace("pr¦obe", "probe").replace("clear", "cl¦ear"),
            "definition"
        ),
        json!([])
    );
    assert_eq!(
        query(
            &providers,
            &body
                .replace("pr¦obe", "probe")
                .replacen("value", "va¦lue", 1),
            "hover"
        )["contents"]["value"],
        "value : _"
    );
}

#[test]
fn abstract_contracts_are_not_shared_implementations() {
    let providers = format!(
        r#"{PROVIDERS}
module Collection(T)
  abstract def visit(& : T ->)
  def check(& : T ->); false; end
end
class List
  include Collection(String)
  def visit(& : String ->); end
end
class Basket
  include Collection(String)
  def visit(& : String ->); end
end"#
    );
    for body in [
        "items = value.items\nitems.check { }\nitems.vis¦it { }",
        "value.inspect_with &.check { }\nvalue.inspect_with &.vis¦it { }",
    ] {
        assert_eq!(query(&providers, body, "definition"), json!([]), "{body}");
    }
    for body in [
        "items = value.items\nitems.ch¦eck { }\nitems.visit { }",
        "value.inspect_with &.ch¦eck { }\nvalue.inspect_with &.visit { }",
    ] {
        let locs = query(&providers, body, "definition");
        assert_eq!(locs.as_array().unwrap().len(), 1, "{body}: {locs}");
        assert_eq!(locs[0]["range"]["start"]["line"], 15, "{body}: {locs}");
    }

    // A known receiver still exposes its declared contract.
    let explicit = "items = value.as(Collection(String))\nitems.vis¦it { }";
    let locs = query(&providers, explicit, "definition");
    assert_eq!(locs[0]["range"]["start"]["line"], 14, "{locs}");

    // Distinct implementations with a common inherited abstract contract
    // must not be forwarded even if the declarations agree by identity.
    let abstract_only = providers
        .replace("class List", "abstract class List")
        .replace("class Basket", "abstract class Basket")
        .replace("def visit(& : String ->); end", "def reset; end");
    let body = "value.inspect_with &.reset\nvalue.inspect_with &.vis¦it { }";
    assert_eq!(query(&abstract_only, body, "definition"), json!([]));
}

#[test]
fn nested_yields_constrain_the_right_field_of_a_pair() {
    let lib = r#"class Object
  def inspect_with(&); yield self; end
end
struct Nil
  def inspect_with(&); self; end
end
class Table(K, V)
  def visit(& : {K, V} ->); end
end
class Entry
  def changed?; end
end
class Other; end
class ByKey
  getter rows : Table(Entry, Other)
end
class ByValue
  getter rows : Table(Other, Entry)
end"#;
    for (args, expected) in [("key.changed?", "ByKey"), ("row.changed?", "ByValue")] {
        for head in ["visit", "inspect_with &.visit"] {
            let body = format!("va¦lue.rows.{head} do |key, row|\n{args}\nend");
            let hover = query(lib, &body, "hover");
            assert_eq!(
                hover["contents"]["value"],
                format!("value : ~{expected}"),
                "{body}: {hover}"
            );
        }
    }
    for body in [
        "va¦lue.rows.visit { |key, row| row = other; row.changed? }",
        "va¦lue.rows.visit { |key, row| key.changed?; row.changed? }",
        "va¦lue.rows.visit { |key, row| list.visit { |row| row.changed? } }",
    ] {
        assert_eq!(
            query(lib, body, "hover")["contents"]["value"],
            "value : _",
            "{body}"
        );
    }
}

#[test]
fn block_overloads_preserve_uncertainty_when_all_known_inputs_agree() {
    let known = "def expose(key : String, & : Parcel ->); end";
    let partial = "def expose(key : Int32, &); yield Parcel.new; yield mystery; end";
    let parcel = "class Parcel\n  def code : Symbol; :ok; end\nend";
    let hover = "expose(missing) { |item| it¦em }";
    let jump = "expose(missing) { |item| item.co¦de }";
    for (first, second) in [(known, partial), (partial, known)] {
        let lib = format!("{parcel}\n{first}\n{second}");
        let item = query(&lib, hover, "hover");
        assert_eq!(item["contents"]["value"], "item : ~Parcel", "{lib}: {item}");
        let locs = query(&lib, jump, "definition");
        assert_eq!(locs[0]["range"]["start"]["line"], 1, "{locs}");
        for conflict in ["Other.new", "nil", "Parcel.new; yield Other.new"] {
            let different = lib.replace("yield Parcel.new", &format!("yield {conflict}"));
            assert_eq!(
                query(&different, hover, "hover")["contents"]["value"],
                "item : _",
                "{different}"
            );
            assert_eq!(query(&different, jump, "definition"), json!([]));
        }
    }
}
