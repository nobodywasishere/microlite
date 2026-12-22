//! Exercise the editor-facing outline, including nesting, exact selections
//! and signatures. Every selection must point back to the advertised name.
use microlite::{DocumentExt, Server, document::Document};
use serde_json::{Value, json};
use std::ops::Range;

const URI: &str = "file:///src/main.cr";

fn open(server: &mut Server, source: &str) {
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":URI,"text":source,"version":1}
    }}));
}

fn symbols(server: &mut Server, source: &str) -> Value {
    let reply = server
        .request(json!({"id":1,"method":"textDocument/documentSymbol",
            "params":{"textDocument":{"uri":URI}}
        }))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    let result = &reply["result"];
    let doc = Document::new(&mut microlite::parser(), source.into(), 1);
    check_ranges(&doc, result, 0..source.len());
    result.clone()
}

fn check_ranges(doc: &Document, symbols: &Value, parent: Range<usize>) {
    let offsets = |r: &Value| doc.offset(&r["start"]).unwrap()..doc.offset(&r["end"]).unwrap();
    for item in symbols.as_array().unwrap() {
        let range = offsets(&item["range"]);
        let selected = offsets(&item["selectionRange"]);
        assert!(
            parent.start <= range.start && range.end <= parent.end,
            "{item}"
        );
        assert!(
            range.start <= selected.start && selected.end <= range.end,
            "{item}"
        );
        assert!(!selected.is_empty(), "{item}");
        assert_eq!(&doc.text[selected], item["name"].as_str().unwrap());
        if let Some(children) = item.get("children") {
            check_ranges(doc, children, range);
        }
    }
}

fn outline(source: &str) -> Value {
    let mut server = Server::default();
    open(&mut server, source);
    symbols(&mut server, source)
}

fn kinds(items: &Value) -> Vec<(&str, u64)> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap(), s["kind"].as_u64().unwrap()))
        .collect()
}

#[test]
fn nested_generic_types_and_reopenings_keep_their_own_children() {
    let items = outline(
        "module HTTP
  private abstract class Handler(T) < Base(T)
    abstract def call(request : T) : Bool
    struct Context
      alias Headers = Hash(String, String)
    end
  end
end
class HTTP::Handler(T)
  def self.build; new; end
end
module HTTP
  VERSION = 1
end
def HTTP.reset; end
",
    );
    assert_eq!(
        kinds(&items),
        [("HTTP", 2), ("HTTP::Handler", 5), ("HTTP", 2), ("reset", 6)]
    );
    let nested = &items[0]["children"];
    assert_eq!(kinds(nested), [("Handler", 5)]);
    assert_eq!(
        nested[0]["detail"],
        "private abstract class Handler(T) < Base(T)"
    );
    let members = &nested[0]["children"];
    assert_eq!(kinds(members), [("call", 6), ("Context", 23)]);
    assert_eq!(
        members[0]["detail"],
        "abstract def call(request : T) : Bool"
    );
    assert_eq!(kinds(&members[1]["children"]), [("Headers", 5)]);
    assert_eq!(
        members[1]["children"][0]["detail"],
        "alias Headers = Hash(String, String)"
    );
    assert_eq!(kinds(&items[1]["children"]), [("build", 6)]);
    assert_eq!(kinds(&items[2]["children"]), [("VERSION", 14)]);
    assert_eq!(items[3]["detail"], "def HTTP.reset");
}

#[test]
fn signatures_include_visibility_defaults_and_return_types_but_exclude_bodies() {
    let items = outline(
        r#"class Store
  private def self.fetch(key : String = "a;b") : String; key; end
  protected def fetch(
    key : K,
    fallback : K
  ) : K forall K
    key
  end
  def fetch # default
    nil
  end
  def clear; end
end
private def ready?; true; end
"#,
    );
    let methods = &items[0]["children"];
    assert_eq!(
        kinds(methods),
        [("fetch", 6), ("fetch", 6), ("fetch", 6), ("clear", 6)]
    );
    assert_eq!(
        methods[0]["detail"],
        r#"private def self.fetch(key : String = "a;b") : String"#
    );
    assert_eq!(
        methods[0]["range"]["start"],
        json!({"line":1,"character":2})
    );
    assert_eq!(
        methods[1]["detail"],
        "protected def fetch(\n    key : K,\n    fallback : K\n  ) : K forall K"
    );
    assert_eq!(methods[2]["detail"], "def fetch");
    assert_eq!(methods[3]["detail"], "def clear");
    assert_eq!(items[1]["kind"], 12);
    assert_eq!(items[1]["detail"], "private def ready?");
}

#[test]
fn operator_setter_and_predicate_selections_include_punctuation() {
    let items = outline(
        "class Buffer
  def [](index : Int32); 0; end
  def []=(index : Int32, value); end
  def +(other : Buffer); self; end
  def name=(value); end
  def empty?; false; end
  def clear!; end
end",
    );
    assert_eq!(
        kinds(&items[0]["children"]),
        [
            ("[]", 6),
            ("[]=", 6),
            ("+", 6),
            ("name=", 6),
            ("empty?", 6),
            ("clear!", 6)
        ]
    );
}

#[test]
fn fields_and_shorthand_parameters_have_distinct_lexical_ranges() {
    let items = outline(
        "class User
  @active = true
  @@count = 0
  @email : String?
  @@cache : Hash(String, User)
  def initialize(@name : String, @id, local : Bool)
    @active = local
    value = @id
  end
end",
    );
    let members = &items[0]["children"];
    assert_eq!(
        kinds(members),
        [
            ("@active", 8),
            ("@@count", 13),
            ("@email", 8),
            ("@@cache", 13),
            ("initialize", 9)
        ]
    );
    assert_eq!(kinds(&members[4]["children"]), [("@name", 8), ("@id", 8)]);
    assert_eq!(members[4]["children"][0]["detail"], "@name : String");
}

#[test]
fn annotation_declarations_enum_members_and_constants_are_distinct() {
    let items = outline(
        "annotation Exposed
end
@[Exposed]
enum Status : UInt8
  Ready
  Running = 7
  Done
  def terminal?; self == Done; end
end
private DEFAULT = Status::Ready
",
    );
    assert_eq!(
        kinds(&items),
        [("Exposed", 11), ("Status", 10), ("DEFAULT", 14)]
    );
    assert_eq!(items[1]["detail"], "enum Status : UInt8");
    assert_eq!(
        kinds(&items[1]["children"]),
        [
            ("Ready", 22),
            ("Running", 22),
            ("Done", 22),
            ("terminal?", 6)
        ]
    );
    assert_eq!(items[1]["children"][1]["detail"], "Running = 7");
    assert_eq!(items[2]["detail"], "private DEFAULT = Status::Ready");
}

#[test]
fn ffi_fields_preserve_all_names_and_functions_keep_their_local_alias() {
    let items = outline(
        "lib LibDraw
  type Size = UInt16
  struct Point
    x, y : Int32
  end
  union Number
    i : Int32
    f : Float32
  end
  fun draw = draw_point(p : Point*) : Void
  $errno : Int32
end
fun exported(x : Int32) : Int32
  x
end",
    );
    assert_eq!(kinds(&items), [("LibDraw", 2), ("exported", 12)]);
    let ffi = &items[0]["children"];
    assert_eq!(
        kinds(ffi),
        [
            ("Size", 5),
            ("Point", 23),
            ("Number", 23),
            ("draw", 12),
            ("$errno", 13)
        ]
    );
    assert_eq!(kinds(&ffi[1]["children"]), [("x", 8), ("y", 8)]);
    assert_eq!(kinds(&ffi[2]["children"]), [("i", 8), ("f", 8)]);
    assert_eq!(ffi[3]["detail"], "fun draw = draw_point(p : Point*) : Void");
    assert_eq!(items[1]["detail"], "fun exported(x : Int32) : Int32");
}

#[test]
fn macro_declarations_do_not_export_text_from_the_template() {
    let items = outline(
        "macro accessor(field)
  def {{field}}; 1; end
end
class User
  accessor name
  getter email : String
  property enabled : Bool
  def count
    value : Int32 = 0
    10.times { |i| value += i }
    value
  end
end",
    );
    assert_eq!(kinds(&items), [("accessor", 12), ("User", 5)]);
    assert_eq!(items[0]["detail"], "macro accessor(field)");
    assert!(items[0].get("children").is_none());
    assert_eq!(kinds(&items[1]["children"]), [("count", 6)]);
    assert!(items[1]["children"][0].get("children").is_none());
}

#[test]
fn empty_buffers_and_non_declarations_do_not_invent_symbols() {
    for source in [
        "",
        "# def fake\n",
        "\"class Hidden; end\"",
        "require \"./user\"",
        "x : Int32 = 1\nx = 2\n",
        "User.new\n",
        "user.",
        "def ",
        "class ",
        "class Broken\n  def \n",
    ] {
        assert_eq!(outline(source), json!([]), "{source}");
    }
    assert_eq!(kinds(&outline("def ok; end\nclass ")), [("ok", 12)]);
}

#[test]
fn selection_positions_use_utf16_and_ignore_carriage_returns() {
    let items = outline("# test\r\n\"🚀\"; def café?; true; end\r\n");
    assert_eq!(
        items[0]["selectionRange"],
        json!({
            "start":{"line":1,"character":10}, "end":{"line":1,"character":15}
        })
    );
    assert_eq!(
        items[0]["range"],
        json!({
            "start":{"line":1,"character":6}, "end":{"line":1,"character":26}
        })
    );
}

#[test]
fn a_dangling_dot_cannot_swallow_the_next_method() {
    let source = "class User\n  def first\n    @name.\n  end\n  private def second; end\nend";
    let items = outline(source);
    assert_eq!(kinds(&items[0]["children"]), [("first", 6), ("second", 6)]);
    assert_eq!(items[0]["children"][1]["detail"], "private def second");
}

#[test]
fn edits_replace_the_outline_without_leaking_imports_or_stale_symbols() {
    let mut server = Server::default();
    server.index_source("file:///src/user.cr", Some("class User; end"), None);
    let saved = "require \"./user\"\nmodule App\n  def run; end\nend";
    let edited = "require \"./user\"\nmodule App\n  def start; end\nend";
    open(&mut server, saved);
    let initial = symbols(&mut server, saved);
    assert_eq!(kinds(&initial), [("App", 2)]);
    for (version, text, expected) in [
        (3, edited, edited),
        (2, saved, edited),
        (3, "", edited),
        (4, "", ""),
        (5, saved, saved),
    ] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":URI,"version":version},"contentChanges":[{"text":text}]
        }}));
        assert_eq!(symbols(&mut server, expected), outline(expected));
    }
    server.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":URI}}}));
    open(&mut server, "def fresh; end");
    assert_eq!(
        kinds(&symbols(&mut server, "def fresh; end")),
        [("fresh", 12)]
    );
}

#[test]
fn missing_end_recovers_the_next_method_as_a_sibling() {
    let items = outline("class C\n def a\n 1\n def b\n end\nend");
    assert_eq!(kinds(&items[0]["children"]), [("a", 6), ("b", 6)]);
}

#[test]
fn status_codes_and_helper_methods_in_the_same_enum() {
    // Reduced from Crystal's src/http/status.cr.
    let items = outline(
        "enum HTTP::Status
  OK = 200
  UNPROCESSABLE_CONTENT = 422
  UNPROCESSABLE_ENTITY = UNPROCESSABLE_CONTENT

  def self.new(status_code : Int32) : self
    previous_def(status_code)
  end

  def code : Int32
    value
  end

  def success? : Bool
    200 <= code <= 299
  end
end",
    );
    assert_eq!(kinds(&items), [("HTTP::Status", 10)]);
    assert_eq!(
        kinds(&items[0]["children"]),
        [
            ("OK", 22),
            ("UNPROCESSABLE_CONTENT", 22),
            ("UNPROCESSABLE_ENTITY", 22),
            ("new", 6),
            ("code", 6),
            ("success?", 6)
        ]
    );
}

#[test]
fn large_constant_initializers_stay_out_of_details() {
    let items = outline("TABLE = [\n  \"data\",\n  \"more data\",\n]\n");
    assert_eq!(kinds(&items), [("TABLE", 14)]);
    assert_eq!(items[0]["detail"], "TABLE");
    assert_eq!(items[0]["range"]["end"]["line"], 3);
}

#[test]
fn comments_between_parameters_do_not_truncate_the_signature() {
    let signature =
        "def self.build(\n  # Size hint\n  capacity : Int,\n  & : Pointer(T) ->\n) : self";
    let items = outline(&format!(
        "class Array(T)\n{signature} # body\n  new(capacity)\nend\nend"
    ));
    assert_eq!(items[0]["children"][0]["detail"], signature);
}

#[test]
fn visibility_and_method_ownership_do_not_leak_into_siblings() {
    let doc = Document::new(
        &mut microlite::parser(),
        "module App
  private class Box(T)
    private def self.make; new; end
    protected def unpack; end
    def read; end
  end
  def Box.reset; end
end"
        .into(),
        1,
    );
    let index = microlite::index::Index::collect(&doc);
    let methods: Vec<_> = index
        .declarations
        .iter()
        .filter(|d| d.kind == microlite::index::DeclarationKind::Method)
        .map(|d| (d.name.as_str(), d.owner(), d.class_method, d.private))
        .collect();
    assert_eq!(
        methods,
        [
            ("make", "App::Box", true, true),
            ("unpack", "App::Box", false, false),
            ("read", "App::Box", false, false),
            ("reset", "App::Box", true, false)
        ]
    );
}

#[test]
fn clients_without_hierarchical_support_get_the_same_symbols_as_a_list() {
    const SOURCE: &str =
        "# 💎\nmodule Shop\n  class Item\n    def price; 1; end\n  end\nend\ndef total; end\n";
    let request = |capabilities: Value| {
        let mut server = Server::default();
        server
            .request(json!({"id":0,"method":"initialize","params":{"capabilities":capabilities}}));
        open(&mut server, SOURCE);
        server
            .request(json!({"id":1,"method":"textDocument/documentSymbol",
                "params":{"textDocument":{"uri":URI}}
            }))
            .unwrap()["result"]
            .take()
    };
    let support = |value: Value| json!({"textDocument":{"documentSymbol":value}});

    for capabilities in [
        json!({}),
        support(json!({})),
        support(json!({"hierarchicalDocumentSymbolSupport":false})),
    ] {
        let at = |line: u32, start: u32, end: u32| {
            json!({"uri":URI,"range":{
                "start":{"line":line,"character":start},"end":{"line":line,"character":end}}})
        };
        assert_eq!(
            request(capabilities),
            json!([
                {"name":"Shop","kind":2,"containerName":"","location":at(1, 7, 11)},
                {"name":"Item","kind":5,"containerName":"Shop","location":at(2, 8, 12)},
                {"name":"price","kind":6,"containerName":"Shop::Item","location":at(3, 8, 13)},
                {"name":"total","kind":12,"containerName":"","location":at(6, 4, 9)}
            ])
        );
    }

    let nested = request(support(json!({"hierarchicalDocumentSymbolSupport":true})));
    assert_eq!(nested[0]["children"][0]["children"][0]["name"], "price");
    assert!(nested[0].get("location").is_none());
}
