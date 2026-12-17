//! Exercise caller lookup through ECR using real workspace and editor updates.
use microlite::Server;
use serde_json::{Value, json};

const VIEW: &str = "file:///app/views/layout.ecr";
const LAYOUT: &str = "file:///app/layout.cr";
const PAGE: &str = "file:///app/page.cr";
const MAIN: &str = "file:///app/main.cr";

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let reply = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{method}: {reply}");
    reply["result"].clone()
}

fn disk(s: &mut Server, uri: &str, text: &str) {
    rpc(s, "microlite/file", json!({"uri":uri,"text":text}));
}

fn open(s: &mut Server, uri: &str, language: &str, text: &str) {
    rpc(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{
            "uri":uri,"languageId":language,"version":1,"text":text
        }}),
    );
}

fn view(s: &mut Server, method: &str, line: usize, character: usize) -> Value {
    rpc(
        s,
        &format!("textDocument/{method}"),
        json!({
            "textDocument":{"uri":VIEW},"position":{"line":line,"character":character}
        }),
    )
}

fn hover(s: &mut Server) -> Value {
    view(s, "hover", 0, 11)["contents"]["value"].clone()
}

fn project() -> Server {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{
            "entrypoints":[
                {"name":"stable","path":"main.cr","crystalVersion":"1.20.0"},
                {"name":"next","path":"main.cr","crystalVersion":"1.21.0","flags":["preview"]}
            ]
        }}]}),
    );
    disk(&mut s, MAIN, "require \"./layout\"\nrequire \"./page\"");
    disk(
        &mut s,
        LAYOUT,
        r#"class User
  def name : String; "Ada"; end
end
class Guest
end
class Layout
  def wrap(io, &block)
    ECR.embed("views/layout.ecr", io)
  end
  def wrap(io, extra, &block); end
end"#,
    );
    open(
        &mut s,
        VIEW,
        "ecr",
        "<% row = yield %>\n<%= row.name %>\n<%= person %>",
    );
    s
}

#[test]
fn inherited_layout_uses_only_calls_to_the_matching_declaration() {
    let mut s = project();
    disk(
        &mut s,
        PAGE,
        r#"class Page < Layout
  def build(io)
    person = User.new
    wrap(io) { person }
    wrap(io, 1) { Guest.new }
  end
end
class Other < Layout
  def wrap(io, &block); end
  def build(io)
    wrap(io) { Guest.new }
  end
end
class Unrelated
  def wrap(io, &block); end
  def build(io)
    wrap(io) { Guest.new }
  end
end"#,
    );
    disk(
        &mut s,
        "file:///app/unused.cr",
        "Layout.new.wrap(0) { Guest.new }",
    );
    assert_eq!(hover(&mut s), "yield : User");
    assert_eq!(
        view(&mut s, "definition", 0, 11),
        json!([{"uri":PAGE,"range":{
            "start":{"line":3,"character":13},"end":{"line":3,"character":23}
        }}])
    );
    assert_eq!(view(&mut s, "definition", 1, 9)[0]["uri"], LAYOUT);
    assert_eq!(view(&mut s, "definition", 2, 5), json!([]));
}

#[test]
fn open_callers_replace_disk_evidence_until_closed() {
    let mut s = project();
    disk(&mut s, PAGE, "class Page; end");
    disk(
        &mut s,
        MAIN,
        "require \"./layout\"\nrequire \"./page\"\nLayout.new.wrap(0) { User.new }",
    );
    assert_eq!(hover(&mut s), "yield : User");
    open(&mut s, PAGE, "crystal", "Layout.new.wrap(0) { Guest.new }");
    assert_eq!(hover(&mut s), "yield : Guest | User");
    let defs = view(&mut s, "definition", 0, 11);
    assert_eq!(defs.as_array().unwrap().len(), 2);
    for uri in [MAIN, PAGE] {
        assert!(defs.as_array().unwrap().iter().any(|d| d["uri"] == uri));
    }
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":PAGE,"version":2},
        "contentChanges":[{"text":"Layout.new.wrap(0) { unknown }"}]}),
    );
    assert_eq!(hover(&mut s), "yield : ~User");
    rpc(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":PAGE}}),
    );
    assert_eq!(hover(&mut s), "yield : User");
    assert_eq!(
        view(&mut s, "definition", 0, 11).as_array().unwrap().len(),
        1
    );
}

#[test]
fn target_switch_reselects_closed_and_unsaved_caller_branches() {
    let mut s = project();
    let source = r#"{% if compare_versions(Crystal::VERSION, "1.21.0") >= 0 && flag?(:preview) %}
  Layout.new.wrap(0) { Guest.new }
{% else %}
  Layout.new.wrap(0) { User.new }
{% end %}"#;
    disk(&mut s, PAGE, source);
    assert_eq!(hover(&mut s), "yield : User");
    for (target, ty, line) in [("next", "Guest", 1), ("stable", "Bool", 3)] {
        rpc(
            &mut s,
            "microlite/selectEntrypoint",
            json!({"rootUri":"file:///app/","name":target}),
        );
        assert_eq!(hover(&mut s), format!("yield : {ty}"));
        assert_eq!(
            view(&mut s, "definition", 0, 11)[0]["range"]["start"]["line"],
            line
        );
        if target == "next" {
            open(
                &mut s,
                PAGE,
                "crystal",
                &source.replace("User.new", "false"),
            );
        }
    }
}

#[test]
fn same_arity_overloads_and_ambiguous_calls_do_not_mix_block_results() {
    let mut s = project();
    disk(
        &mut s,
        LAYOUT,
        r#"def layout(label : String, &block)
  ECR.render("views/layout.ecr")
end
def layout(index : Int32, &block); end"#,
    );
    disk(
        &mut s,
        PAGE,
        r#"layout("label") do
  12
end
layout(9) { false }
def render(value)
  layout(value) { "ambiguous" }
end"#,
    );
    assert_eq!(hover(&mut s), "yield : Int32");
    assert_eq!(
        view(&mut s, "definition", 0, 11),
        json!([{"uri":PAGE,"range":{
            "start":{"line":0,"character":16},"end":{"line":2,"character":3}
        }}])
    );
}
