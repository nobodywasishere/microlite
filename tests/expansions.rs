use microlite::{Expansion, Server};
use serde_json::{Value, json};

const ROOT: &str = "file:///app";
const SOURCE: &str = "file:///app/widget.cr";
const CODE: &str = "class Widget\n  add_fields :price\nend\n";
const MAIN: &str = "file:///app/main.cr";

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let reply = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{method}: {reply}");
    reply["result"].clone()
}

fn open(s: &mut Server, uri: &str, text: &str) {
    rpc(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"version":1,"text":text}}),
    );
}

fn setup() -> Server {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":ROOT},{"uri":"file:///app/other"}]}),
    );
    s.index_source(SOURCE, Some(CODE), None);
    open(
        &mut s,
        MAIN,
        "require \"./widget\"\nwidget = Widget.new\nwidget.price(2)\n",
    );
    s
}

fn begin(s: &mut Server) -> u64 {
    s.begin_expansions(ROOT).unwrap()
}

fn field(uri: &str, source: &str) -> Expansion {
    Expansion(uri.into(), 2, 3, "Widget".into(), source.into())
}

fn apply(s: &mut Server, ticket: u64) -> bool {
    s.install_expansions(
        "file:///app/",
        ticket,
        &[
            field(SOURCE, "def price(count : Int32) : Float64; 1.0; end"),
            field(
                SOURCE,
                "def price(currency : String) : String; currency; end",
            ),
            field(SOURCE, "def broken("),
            Expansion(
                SOURCE.into(),
                99,
                3,
                "Widget".into(),
                "def invalid; end".into(),
            ),
            Expansion(
                "file:///app/other/types.cr".into(),
                1,
                1,
                "Widget".into(),
                "def foreign; end".into(),
            ),
            Expansion(
                "file:///missing.cr".into(),
                1,
                1,
                "Widget".into(),
                "def absent; end".into(),
            ),
        ],
    )
    .unwrap()
}

fn query(s: &mut Server, method: &str, col: u32) -> Value {
    rpc(
        s,
        &format!("textDocument/{method}"),
        json!({"textDocument":{"uri":MAIN},"position":{"line":2,"character":col}}),
    )
}
#[test]
fn compiled_methods_use_real_source_and_never_offer_a_rename() {
    let mut s = setup();
    assert_eq!(query(&mut s, "definition", 9), json!([]));
    let ticket = begin(&mut s);
    assert!(apply(&mut s, ticket));
    assert!(!apply(&mut s, ticket));
    let hits = query(&mut s, "definition", 9);
    assert_eq!(
        hits,
        json!([{"uri":SOURCE,"range":{"start":{"line":1,"character":2},"end":{"line":1,"character":12}}}])
    );
    assert_eq!(
        query(&mut s, "hover", 9)["contents"]["value"],
        "def price(count : Int32) : Float64"
    );
    let items = query(&mut s, "completion", 7);
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "price"),
        "{items}"
    );
    assert!(items.as_array().unwrap().iter().all(|i| !matches!(
        i["label"].as_str(),
        Some("invalid" | "broken" | "foreign" | "absent")
    )));
    let reply=s.request(json!({"id":2, "method":"textDocument/rename","params":{"newName":"cost","textDocument":{"uri":MAIN},"position":{"line":2,"character":9}}})).unwrap();
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("generated"),
        "{reply}"
    );
}
#[test]
fn disk_changes_supersede_compilation_and_open_edits_hide_generated_bindings() {
    let mut s = setup();
    let stale = begin(&mut s);
    let current = begin(&mut s);
    assert!(!apply(&mut s, stale));
    assert!(apply(&mut s, current));
    let hits = query(&mut s, "definition", 9);
    assert_eq!(hits[0]["uri"], SOURCE);
    open(&mut s, SOURCE, CODE);
    assert_eq!(query(&mut s, "definition", 9), hits);
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":SOURCE,"version":2},"contentChanges":[{"text":"class Widget; end"}]}),
    );
    assert_eq!(query(&mut s, "definition", 9), json!([]));
    rpc(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":SOURCE}}),
    );
    assert_eq!(query(&mut s, "definition", 9), hits);
    s.index_source("file:///app/other/types.cr", Some("class Box; end"), None);
    assert_eq!(query(&mut s, "definition", 9), hits);
    s.index_source("file:///app/macros.cr", Some("# new"), None);
    assert_eq!(query(&mut s, "definition", 9), json!([]));
    let ticket = begin(&mut s);
    s.index_source(SOURCE, Some("class Widget; end"), None);
    assert!(!apply(&mut s, ticket));
    assert_eq!(query(&mut s, "definition", 9), json!([]));
}

#[test]
fn a_reflected_owner_does_not_shadow_its_real_type_declaration_in_another_file() {
    let mut s = setup();
    let origin = "file:///app/emit.cr";
    s.index_source(origin, Some("generate\n"), None);
    open(
        &mut s,
        MAIN,
        "require \"./widget\"\nrequire \"./emit\"\nWidget.new.total",
    );
    let ticket = begin(&mut s);
    let records = [
        Expansion(
            origin.into(),
            1,
            1,
            String::new(),
            "class Widget; end".into(),
        ),
        Expansion(
            origin.into(),
            1,
            1,
            "Widget".into(),
            "def total; 10; end".into(),
        ),
    ];
    assert_eq!(s.install_expansions(ROOT, ticket, &records), Some(true));
    let ty = query(&mut s, "definition", 2);
    assert_eq!(ty.as_array().unwrap().len(), 1, "{ty}");
    assert_eq!(ty[0]["uri"], SOURCE);
    assert_eq!(query(&mut s, "definition", 12)[0]["uri"], origin);
}

#[test]
fn a_partial_call_after_a_multiline_invocation_keeps_its_generated_members() {
    let mut s = setup();
    let code = "class Widget\n  add_fields(\n    :price\n  )\nend\nWidget.new.price(1)\n";
    s.index_source(SOURCE, Some(code), None);
    open(&mut s, SOURCE, code);
    let ticket = begin(&mut s);
    let partial = code.replace("price(1)", "");
    let edit = |s: &mut Server, version: i64, text: &str| {
        rpc(
            s,
            "textDocument/didChange",
            json!({"textDocument":{"uri":SOURCE,"version":version},"contentChanges":[{"text":text}]}),
        );
    };
    let completes = |s: &mut Server| {
        let items = rpc(
            s,
            "textDocument/completion",
            json!({"textDocument":{"uri":SOURCE},"position":{"line":5,"character":11}}),
        );
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "price")
    };
    edit(&mut s, 2, &partial);
    // An edit can also arrive after the compiler has started.
    assert!(apply(&mut s, ticket));
    assert!(completes(&mut s));
    edit(&mut s, 3, &partial.replace(":price", ":total"));
    assert!(!completes(&mut s));
    assert_eq!(query(&mut s, "definition", 9), json!([]));
    edit(&mut s, 4, &partial);
    assert!(completes(&mut s));
    edit(&mut s, 5, &code.replace("price(1)", "new_member(1)"));
    assert_eq!(query(&mut s, "definition", 9)[0]["uri"], SOURCE);
    rpc(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":SOURCE}}),
    );
    assert_eq!(query(&mut s, "definition", 9)[0]["uri"], SOURCE);
}

#[test]
fn saved_and_live_declarations_share_the_literal_location_and_keep_distinct_overloads() {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":ROOT}]}),
    );
    let source = r#"class Widget
  {% unless flag?(:disabled) %}
    def convert(input : Int32*, callback : Void* -> Void*); end
    def convert(input : UInt8*, callback : Void* -> Void*); end
    def size; end
  {% end %}
end"#;
    s.index_source(SOURCE, Some(source), None);
    open(
        &mut s,
        MAIN,
        "require \"./widget\"\nw = Widget.new\nw.convert(input, callback)\nw.size",
    );
    let targets = |s: &mut Server, line| {
        rpc(
            s,
            "textDocument/definition",
            json!({
                "textDocument":{"uri":MAIN},"position":{"line":line,"character":3}
            }),
        )
    };
    let overloads = targets(&mut s, 2);
    assert_eq!(overloads.as_array().unwrap().len(), 2, "{overloads}");
    let size = targets(&mut s, 3);
    assert_eq!(size[0]["range"]["start"]["line"], 4);
    let ticket = begin(&mut s);
    let records = [
        "def convert(input : ::Pointer(Int32), callback : ::Pointer(Void) -> ::Pointer(Void)); end",
        "def convert(input : ::Pointer(UInt8), callback : ::Pointer(Void) -> ::Pointer(Void)); end",
        "def size; end",
    ]
    .map(|method| field(SOURCE, method));
    assert_eq!(s.install_expansions(ROOT, ticket, &records), Some(true));
    assert_eq!(targets(&mut s, 2), overloads);
    assert_eq!(targets(&mut s, 3), size);
}

#[test]
fn a_workspace_sdk_drops_compiled_declarations_on_refresh_and_save() {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":ROOT}]}),
    );
    // A live macro also adds a method to this file, so its SDK overlay
    // includes both ordinary declarations and any compiler snapshot.
    let source =
        format!("{CODE}\nmacro stamp\n  def self.stamped; end\nend\nclass Widget\n  stamp\nend");
    s.index_stdlib(SOURCE, Some(&source), Some(ROOT));
    s.index_source(SOURCE, Some(&source), None);
    let text = "require \"./widget\"\nwidget = Widget.new\nwidget.price(2)\n";
    open(&mut s, MAIN, text);
    let has_price = |s: &mut Server| !query(s, "definition", 9).as_array().unwrap().is_empty();
    assert!(!has_price(&mut s));
    let ticket = begin(&mut s);
    assert!(apply(&mut s, ticket));
    assert!(has_price(&mut s));
    let ticket = begin(&mut s);
    assert!(!has_price(&mut s));
    assert!(apply(&mut s, ticket));
    assert!(has_price(&mut s));
    s.index_source(MAIN, Some(text), None);
    assert!(!has_price(&mut s));
}
