use serde_json::{Value, json};
use uvite::Server;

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
    rpc(&mut s, "uvite/file", json!({"uri":SOURCE,"text":CODE}));
    open(
        &mut s,
        MAIN,
        "require \"./widget\"\nwidget = Widget.new\nwidget.price(2)\n",
    );
    s
}

fn begin(s: &mut Server) -> Value {
    rpc(s, "uvite/beginExpansions", json!({"rootUri":ROOT}))
}
fn apply(s: &mut Server, ticket: Value) -> Value {
    rpc(
        s,
        "uvite/expansions",
        json!({"rootUri":"file:///app/", "ticket":ticket,"records":[
            [SOURCE,2,3,"Widget","def price(count : Int32) : Float64; 1.0; end"],
            [SOURCE,2,3,"Widget","def price(currency : String) : String; currency; end"],
            [SOURCE,2,3,"Widget","def broken("],
            [SOURCE,99,3,"Widget","def invalid; end"],
            ["file:///app/other/types.cr",1,1,"Widget","def foreign; end"],
            ["file:///missing.cr",1,1,"Widget","def absent; end"]
        ]}),
    )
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
    assert_eq!(apply(&mut s, ticket.clone()), true);
    assert_eq!(apply(&mut s, ticket), false);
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
    assert_eq!(apply(&mut s, stale), false);
    assert_eq!(apply(&mut s, current), true);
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
    rpc(
        &mut s,
        "uvite/file",
        json!({"uri":"file:///app/other/types.cr","text":"class Box; end"}),
    );
    assert_eq!(query(&mut s, "definition", 9), hits);
    rpc(
        &mut s,
        "uvite/file",
        json!({"uri":"file:///app/macros.cr","text":"# new"}),
    );
    assert_eq!(query(&mut s, "definition", 9), json!([]));
    let ticket = begin(&mut s);
    rpc(
        &mut s,
        "uvite/file",
        json!({"uri":SOURCE,"text":"class Widget; end"}),
    );
    assert_eq!(apply(&mut s, ticket), false);
    assert_eq!(query(&mut s, "definition", 9), json!([]));
}

#[test]
fn a_reflected_owner_does_not_shadow_its_real_type_declaration_in_another_file() {
    let mut s = setup();
    let origin = "file:///app/emit.cr";
    rpc(
        &mut s,
        "uvite/file",
        json!({"uri":origin,"text":"generate\n"}),
    );
    open(
        &mut s,
        MAIN,
        "require \"./widget\"\nrequire \"./emit\"\nWidget.new.total",
    );
    let ticket = begin(&mut s);
    rpc(
        &mut s,
        "uvite/expansions",
        json!({"rootUri":ROOT,"ticket":ticket,"records":[
            [origin,1,1,"","class Widget; end"],
            [origin,1,1,"Widget","def total; 10; end"]
        ]}),
    );
    let ty = query(&mut s, "definition", 2);
    assert_eq!(ty.as_array().unwrap().len(), 1, "{ty}");
    assert_eq!(ty[0]["uri"], SOURCE);
    assert_eq!(query(&mut s, "definition", 12)[0]["uri"], origin);
}
