use microlite::{IndexExt, Server, document::Document, index::Index, parser};
use serde_json::{Value, json};

const URI: &str = "file:///app/model.cr";
const MODEL: &str = r#"module Feed
  struct Stamp
    def minute : Int32; 0; end
  end
  module Printable
    def print; end
  end
  record Hour,
    time : Stamp,
    # Confidence score.
    score : Float64? = nil,
    label = "💡", active = true do
    include Printable
    def self.now : Hour; new(Stamp.new); end
    def summary : String; label; end
    record Detail, id : Int64
  end
  record Packet(T, U), payload : T, fallback : U? = nil do
    def previous : U?; fallback; end
  end
  alias ClockPacket = Packet(Stamp, Stamp)
  class Store
    getter packets = [] of Packet(Stamp, Bool)
  end
end

class Array(T)
  def update(& : T -> _); end
end
"#;

fn request(method: &str, marked: &str) -> Value {
    let mut server = Server::default();
    let uri = "file:///app/main.cr";
    let (before, after) = marked.split_once('¦').unwrap();
    let source =
        format!("require \"./model\"\nh = Feed::Hour.new(Feed::Stamp.new)\n{before}{after}");
    server.index_source(URI, Some(MODEL), None);
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":source}
    }}));
    let response = server.request(json!({"id":1,"method":format!("textDocument/{method}"),
        "params":{"textDocument":{"uri":uri},"position":{"line":2,"character":before.encode_utf16().count()}}
    })).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn nested_record_and_getters_navigate_to_their_literal_source() {
    for (expr, line, start, end) in [
        ("Feed::Ho¦ur", 7, 9, 13),
        ("Feed::Hour.n¦ew(Feed::Stamp.new)", 7, 9, 13),
        ("h.ti¦me", 8, 4, 8),
        ("Feed::Hour.now.time.mi¦nute", 2, 8, 14),
        ("h.act¦ive", 11, 18, 24),
        ("h.sum¦mary", 14, 8, 15),
        ("h.pr¦int", 5, 8, 13),
        ("Feed::Hour::Detail.new(1_i64).i¦d", 15, 19, 21),
    ] {
        assert_eq!(
            request("definition", expr),
            json!([{"uri":URI, "range":{
                "start":{"line":line,"character":start}, "end":{"line":line,"character":end}
            }}]),
            "{expr}"
        );
    }
}

#[test]
fn typed_and_defaulted_fields_are_read_only_and_keep_their_documentation() {
    let items = request("completion", "h.¦");
    let items = items.as_array().unwrap();
    for (key, expected) in [
        ("time", "Stamp"),
        ("score", "Float64?"),
        ("label", "String"),
        ("active", "Bool"),
    ] {
        let item = items.iter().find(|item| item["label"] == key).unwrap();
        assert_eq!(item["detail"], format!("Feed::Hour#{key} : {expected}"));
        assert!(!items.iter().any(|item| item["label"] == format!("{key}=")));
    }
    assert!(
        !items
            .iter()
            .any(|item| item["label"] == "now" || item["label"] == "initialize")
    );
    let hover = request("hover", "h.sc¦ore");
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Confidence score.")
    );
    assert_eq!(
        request("hover", "h.ti¦me")["contents"]["value"],
        "def time : Stamp\ntime : Feed::Stamp"
    );
}

#[test]
fn constructor_parameters_preserve_defaults_and_source_order() {
    let result = request(
        "signatureHelp",
        "Feed::Hour.new(Feed::Stamp.new, active: ¦false)",
    );
    assert_eq!(result["activeParameter"], 3, "{result}");
    assert_eq!(
        result["signatures"][0]["parameters"],
        json!([
            {"label":"@time : Stamp"}, {"label":"@score : Float64? = nil"},
            {"label":"@label = \"💡\""}, {"label":"@active = true"}
        ])
    );
}

#[test]
fn generic_records_bind_their_type_parameters_on_getters_and_nested_methods() {
    for (expr, row, source) in [
        ("Feed::Pac¦ket", 17, "Packet"),
        (
            "def read(p : Feed::Packet(T, Bool)) forall T; p.pay¦load; end",
            17,
            "payload",
        ),
        (
            "Feed::Store.new.packets.update { |p| p.payload.mi¦nute }",
            2,
            "minute",
        ),
        (
            "def read(p : Feed::Packet(Feed::Stamp, Bool)); p.pay¦load; end",
            17,
            "payload",
        ),
        (
            "def read(p : Feed::Packet(Bool, Feed::Stamp)); p.fall¦back; end",
            17,
            "fallback",
        ),
        (
            "Feed::Packet(Feed::Stamp, Bool).new(Feed::Stamp.new).payload.mi¦nute",
            2,
            "minute",
        ),
        (
            "def read(p : Feed::Packet(Bool, Feed::Stamp)); p.previous.not_nil!.mi¦nute; end",
            2,
            "minute",
        ),
        (
            "def read(p : Feed::ClockPacket); p.payload.mi¦nute; end",
            2,
            "minute",
        ),
        (
            "def read(p : Feed::ClockPacket); p.previous.not_nil!.mi¦nute; end",
            2,
            "minute",
        ),
    ] {
        let line = MODEL.lines().nth(row).unwrap();
        let column = line.find(source).unwrap();
        assert_eq!(
            request("definition", expr),
            json!([{"uri":URI,"range":{
                "start":{"line":row,"character":column}, "end":{"line":row,"character":column + source.len()}
            }}]),
            "{expr}"
        );
    }
    let info = request(
        "signatureHelp",
        "Feed::Packet(Feed::Stamp, Bool).new(Feed::Stamp.new, ¦true)",
    );
    assert_eq!(
        info["signatures"][0]["parameters"],
        json!([
            {"label":"@payload : T"}, {"label":"@fallback : U? = nil"}
        ])
    );
}

#[test]
fn unknown_argument_shapes_are_not_partial_type_declarations() {
    for text in [
        "other.record User, id : Int32",
        "record make_name(), id : Int32",
        "record User(), id : Int32",
        "record User(T?), id : T",
        "record User(Array(T)), id : T",
        "record User(App::T), id : T",
        "record User(T), id : T, *more",
        "record User, id : Int32, *more",
        "record User, id: Int32",
        "record User, id :",
        "record User, id : Int32 do |x|; end",
    ] {
        let doc = Document::new(&mut parser(), text.into(), 1);
        let index = Index::collect(&doc);
        assert!(index.declarations.is_empty(), "{text}");
    }
}

#[test]
fn record_block_declarations_stay_nested_in_the_outline() {
    let doc = Document::new(&mut parser(), MODEL.into(), 1);
    let symbols = Index::collect(&doc).symbols();
    let record = &symbols[0]["children"][2];
    assert_eq!(record["name"], "Hour");
    assert_eq!(record["kind"], 23);
    let names = record["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["now", "summary", "Detail"]);
}

#[test]
fn record_collection_defaults_agree_with_the_rendered_initializer() {
    let mut parser = parser();
    let doc = Document::new(&mut parser, "record Report, issues = [] of Issue".into(), 1);
    let index = Index::collect(&doc);
    let field = index
        .declarations
        .iter()
        .find(|d| d.name == "@issues")
        .unwrap();
    let rendered = Index::rendered_fragment(
        &Default::default(),
        &mut parser,
        "struct Report\n getter issues\n def initialize(@issues = [] of Issue); end\nend".into(),
        "",
    )
    .unwrap();
    assert!(rendered.confirms(field));
}
