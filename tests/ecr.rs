//! Exercise template queries through the public server using the original ECR coordinates.
use microlite::Server;
use serde_json::{Value, json};

const VIEW: &str = "file:///app/views/show.ecr";
const ENTRY: &str = "file:///app/src/entrypoint.cr";
const MODEL: &str = "file:///app/src/user.cr";
const HOST: &str = "file:///app/src/pages.cr";

fn disk(s: &mut Server, uri: &str, text: &str) {
    s.request(json!({"method":"microlite/file","params":{"uri":uri,"text":text}}));
}

fn project() -> Server {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}));
    disk(&mut s, ENTRY, "require \"./user\"\nrequire \"./pages\"\n");
    disk(
        &mut s,
        MODEL,
        "class User\n  def name : String\n    \"Ada\"\n  end\nend\nclass Guest\n  def title; end\nend\n",
    );
    s
}

fn open(s: &mut Server, uri: &str, language: &str, text: &str) {
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":language,"version":1,"text":text
        }}}),
    );
}

fn change(s: &mut Server, uri: &str, version: usize, text: &str) {
    s.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]
    }}));
}

fn range(line: usize, start: usize, end: usize) -> Value {
    json!({"start":{"line":line,"character":start},"end":{"line":line,"character":end}})
}

fn query(s: &mut Server, uri: &str, method: &str, mut params: Value) -> Value {
    params["textDocument"] = json!({"uri":uri});
    let mut reply = s
        .request(json!({
            "id":1,"method":format!("textDocument/{method}"),"params":params
        }))
        .unwrap();
    assert!(reply.get("error").is_none(), "{method}: {reply}");
    reply["result"].take()
}

fn at(s: &mut Server, uri: &str, method: &str, line: usize, col: usize) -> Value {
    query(
        s,
        uri,
        method,
        json!({"position":{"line":line,"character":col}}),
    )
}

#[test]
fn untitled_template_uses_utf16_for_signatures_hints_and_navigation_across_tags() {
    let mut s = Server::default();
    let uri = "untitled:Template";
    open(
        &mut s,
        uri,
        "html.ecr",
        "<% def find(q : String, limit : Int32); end %>\r\n🌗 <b><%-= find(\"🔍\", 2) -%></b>",
    );
    let symbols = query(&mut s, uri, "documentSymbol", json!({}));
    assert_eq!(symbols[0]["selectionRange"], range(0, 7, 11));
    assert_eq!(
        at(&mut s, uri, "definition", 1, 13),
        json!([{"uri":uri,"range":range(0,7,11)}])
    );
    assert_eq!(at(&mut s, uri, "hover", 1, 13)["range"], range(1, 11, 15));
    let help = at(&mut s, uri, "signatureHelp", 1, 22);
    assert_eq!(help["activeParameter"], 1);
    assert_eq!(
        help["signatures"][0]["parameters"][1]["label"],
        "limit : Int32"
    );
    let hints = query(&mut s, uri, "inlayHint", json!({"range":range(1, 11, 24)}));
    assert_eq!(hints.as_array().unwrap().len(), 2);
    for (i, (label, col)) in [("q:", 16), ("limit:", 22)].into_iter().enumerate() {
        assert_eq!(hints[i]["label"], label);
        assert_eq!(hints[i]["position"], json!({"line":1,"character":col}));
    }
}

#[test]
fn markup_escaped_tags_and_comments_never_offer_crystal_results() {
    let mut s = Server::default();
    open(
        &mut s,
        VIEW,
        "html",
        "<% def find(q); end %>\n<p>find(1)</p>\n<%%find(1)%>\n<%#find(1)%>\n<% #find(1) %>",
    );
    for (line, start) in [(1, 3), (2, 3), (3, 3), (4, 4)] {
        for method in ["completion", "definition"] {
            assert_eq!(
                at(&mut s, VIEW, method, line, start + 2),
                json!([]),
                "{method} on {line}"
            );
        }
        assert!(at(&mut s, VIEW, "hover", line, start + 2).is_null());
        assert!(at(&mut s, VIEW, "signatureHelp", line, start + 5).is_null());
        assert_eq!(
            query(
                &mut s,
                VIEW,
                "inlayHint",
                json!({"range":range(line, start, start+7)})
            ),
            json!([])
        );
    }
}

#[test]
fn template_sees_entrypoint_and_explicit_imports_but_not_unrelated_files() {
    let mut s = project();
    let helper = "file:///app/views/helper.cr";
    disk(&mut s, helper, "class Helper\n  def title; end\nend");
    disk(
        &mut s,
        "file:///app/spec/user.cr",
        "class User\n  def name; end\nend",
    );
    open(
        &mut s,
        VIEW,
        "html",
        "<% require \"./helper\" %>\n<%= User.new.name %>\n<%= Helper.new.title %>",
    );
    for (line, uri, end) in [(1, MODEL, 10), (2, helper, 11)] {
        assert_eq!(
            at(&mut s, VIEW, "definition", line, 16),
            json!([{"uri":uri,"range":range(1,6,end)}])
        );
    }
}

#[test]
fn completion_edits_preserve_template_delimiters_while_typing() {
    let mut s = project();
    open(&mut s, VIEW, "html.ecr", "");
    for (i, (left, right, replaced)) in [
        ("💎 <%= user.", "name %>", 4),
        ("<%=user.", "%>", 0),
        ("<%-= user.", "-%>", 0),
        ("<%= user.", "", 0),
    ]
    .into_iter()
    .enumerate()
    {
        let col = left.encode_utf16().count();
        change(
            &mut s,
            VIEW,
            i + 2,
            &format!("<% user = User.new %>\n{left}{right}"),
        );
        let items = at(&mut s, VIEW, "completion", 1, col);
        let name = items
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["label"] == "name")
            .unwrap_or_else(|| panic!("{left}{right}: {items}"));
        assert_eq!(
            name["textEdit"],
            json!({"newText":"name","range":range(1,col,col+replaced)})
        );
    }
}

#[test]
fn rendered_template_tracks_the_live_parameter_type_and_restores_it_on_close() {
    let mut s = project();
    let host = "def show(user : User); ECR.render(\"views/show.ecr\"); end";
    // An unrelated render site must not seed the template before its host is indexed.
    disk(&mut s, "file:///app/spec/preview.cr", host);
    open(&mut s, VIEW, "html.ecr", "💎 <%= user.name %>");
    assert_eq!(at(&mut s, VIEW, "definition", 0, 14), json!([]));
    disk(&mut s, HOST, host);
    let check = |s: &mut Server, is_user: bool| {
        assert_eq!(
            at(s, VIEW, "definition", 0, 8),
            json!([{"uri":HOST,"range":range(0,9,13)}])
        );
        let items = at(s, VIEW, "completion", 0, 12);
        let has = |name: &str| items.as_array().unwrap().iter().any(|i| i["label"] == name);
        assert_eq!(has("name"), is_user, "{items}");
        assert_eq!(has("title"), !is_user, "{items}");
        let expected = if is_user {
            json!([{"uri":MODEL,"range":range(1,6,10)}])
        } else {
            json!([])
        };
        assert_eq!(at(s, VIEW, "definition", 0, 14), expected);
    };
    check(&mut s, true);
    open(&mut s, HOST, "crystal", host);
    change(&mut s, HOST, 2, &host.replace("User", "Guest"));
    check(&mut s, false);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":HOST}}}));
    check(&mut s, true);
}

#[test]
fn structural_captures_allow_navigation_without_authorizing_rename() {
    for warm in [false, true] {
        let mut s = project();
        disk(
            &mut s,
            MODEL,
            "class Writer\n  def visible; end\n  def touch; end\nend",
        );
        let host = "def show(w)\n  w.visible\n  ECR.render(\"views/show.ecr\")\nend";
        disk(&mut s, HOST, host);
        open(&mut s, VIEW, "ecr", "<%= w.touch %>");
        let target = json!([{"uri": MODEL, "range": range(2, 6, 11)}]);
        if warm {
            assert_eq!(at(&mut s, VIEW, "definition", 0, 8), target);
        }
        for method in ["prepareRename", "rename"] {
            let reply = s
                .request(json!({"id":1,"method":format!("textDocument/{method}"),
                "params":{"textDocument":{"uri":VIEW},"position":{"line":0,"character":8},
                "newName":"update"}}))
                .unwrap();
            assert_eq!(
                reply["error"]["code"], -32803,
                "{method} warm={warm}: {reply}"
            );
        }
        assert_eq!(at(&mut s, VIEW, "definition", 0, 8), target);

        open(
            &mut s,
            HOST,
            "crystal",
            &host.replace("show(w)", "show(w : Writer)"),
        );
        let prepared = at(&mut s, VIEW, "prepareRename", 0, 8);
        assert_eq!(
            prepared,
            json!({"range":range(0,6,11),"placeholder":"touch"})
        );
        let renamed = query(
            &mut s,
            VIEW,
            "rename",
            json!({"position":{"line":0,"character":8},"newName":"update"}),
        );
        let changes = renamed["documentChanges"].as_array().unwrap();
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert_eq!(changes[0]["textDocument"]["uri"], MODEL);
        assert_eq!(changes[1]["textDocument"]["uri"], VIEW);
        assert_eq!(changes[1]["edits"][0]["range"], range(0, 6, 11));
    }
}

#[test]
fn a_template_shared_by_two_renderers_can_navigate_both_parameter_and_getter_receivers() {
    let mut s = project();
    let host = r#"module Views
  class Reader
    def name : String; end
  end
  class Layout
    def initialize(@user : Reader); end
  end
  alias Base = Layout
  module Helpers
    getter user
  end
  class Page < Base
    include Helpers
    def show
      render("show.ecr")
    end
  end
  def self.other(user : User)
    ECR.render("show.ecr")
  end
end"#;
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "html.ecr", "<%= user.name %>");
    let locations = at(&mut s, VIEW, "definition", 0, 11);
    let files = locations.as_array().unwrap();
    assert_eq!(files.len(), 2, "{locations}");
    assert!(
        files
            .iter()
            .any(|target| target["uri"] == MODEL && target["range"] == range(1, 6, 10))
    );
    assert!(
        files
            .iter()
            .any(|target| target["uri"] == HOST && target["range"] == range(2, 8, 12))
    );
    let items = at(&mut s, VIEW, "completion", 0, 10);
    assert_eq!(
        items
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["label"] == "name")
            .count(),
        1
    );
}

#[test]
fn completing_an_unterminated_require_never_replaces_markup_or_another_tag() {
    let mut s = project();
    disk(&mut s, "file:///app/views/helper.cr", "class Helper; end");
    open(&mut s, VIEW, "html.ecr", "");
    let left = "💎 <% require \"";
    let col = left.encode_utf16().count();
    for (i, tail) in ["%><h1>important</h1>", "-%><%= \"next\" %>", "%>💎"]
        .into_iter()
        .enumerate()
    {
        change(&mut s, VIEW, i + 2, &format!("{left}./he{tail}"));
        let items = at(&mut s, VIEW, "completion", 0, col + 4);
        let edit = &items[0]["textEdit"];
        assert_eq!(
            edit,
            &json!({"range":range(0,col,col + 4),"newText":"./helper\""}),
            "{tail} {items}"
        );
    }
}

#[test]
fn captures_keep_generic_arguments_across_distinct_renderers() {
    let mut s = project();
    let host =
        |ty: &str| format!("def show(items : {ty})\n  ECR.render(\"views/show.ecr\")\nend\n");
    let view = "<%= items %>";
    open(&mut s, VIEW, "ecr", view);
    for ty in [
        "Array(User)",
        "Array(String?)",
        "Array(Hash(String, User?))?",
        "User?",
    ] {
        disk(&mut s, HOST, &host(ty));
        assert_eq!(
            at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
            format!("items : {ty}")
        );
    }
    let one = host("Array(User)");
    let two = host("Array(Guest)").replace("show(", "preview(");
    disk(&mut s, HOST, &format!("{one}{two}"));
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "items : Array(Guest) | Array(User)"
    );
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 5)
            .as_array()
            .unwrap()
            .len(),
        2
    );
    disk(
        &mut s,
        HOST,
        &format!("{one}{}", two.replace("Guest", "User")),
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "items : Array(User)"
    );
}

#[test]
fn captured_defaults_and_nil_guards_match_local_bindings() {
    let mut s = project();
    disk(
        &mut s,
        HOST,
        r#"def show(user : User?, height = 160)
  ECR.render("views/show.ecr")
end
show(nil)
"#,
    );
    open(
        &mut s,
        VIEW,
        "ecr",
        "<%= height %>\n<% if user %>\n<%= user.name %>\n<% end %>\n<%= user %>",
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "height : Int32"
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 2, 5)["contents"]["value"],
        "user : User"
    );
    assert_eq!(at(&mut s, VIEW, "definition", 2, 10)[0]["uri"], MODEL);
    assert_eq!(
        at(&mut s, VIEW, "hover", 4, 5)["contents"]["value"],
        "user : User?"
    );
    disk(
        &mut s,
        HOST,
        r#"def show(user : User?, height = 160)
  ECR.render("views/show.ecr")
end
show(nil, "tall")
"#,
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "height : Int32"
    );
}

#[test]
fn def_to_s_uses_the_rendered_instance_and_preserves_the_actual_record_fields() {
    let mut s = project();
    let host = r##"module Views
  record Page, user : User do
    ECR.def_to_s "#{__DIR__}/../views/show page.html"
  end
end"##;
    let uri = "file:///app/views/show%20page.html";
    disk(&mut s, HOST, host);
    open(&mut s, uri, "crystal", "<p>user</p>\n💎<%= user.name %>");
    assert_eq!(at(&mut s, uri, "definition", 0, 4), json!([]));
    let target = at(&mut s, uri, "definition", 1, 8);
    assert_eq!(target, json!([{"uri":HOST,"range":range(1,15,19)}]));
    assert_eq!(
        at(&mut s, uri, "definition", 1, 13),
        json!([{"uri":MODEL,"range":range(1,6,10)}])
    );
    assert_eq!(
        at(&mut s, uri, "hover", 1, 13)["contents"]["value"],
        "def name : String"
    );
    open(
        &mut s,
        HOST,
        "crystal",
        &host.replace("user : User", "user : Guest"),
    );
    assert_eq!(at(&mut s, uri, "definition", 1, 13), json!([]));
    change(&mut s, uri, 2, "💎<%= user.ti %>");
    let items = at(&mut s, uri, "completion", 0, 13);
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["label"] == "title"),
        "{items}"
    );
    change(
        &mut s,
        HOST,
        2,
        &host.replace("show page.html", "elsewhere.html"),
    );
    assert_eq!(at(&mut s, uri, "definition", 0, 8), json!([]));
}

#[test]
fn relative_paths_are_exact_and_do_not_bind_another_directorys_template() {
    let mut s = project();
    disk(
        &mut s,
        ENTRY,
        "require \"./user\"\nrequire \"./a/page\"\nrequire \"./b/page\"\n",
    );
    for (folder, ty) in [("a", "User"), ("b", "Guest")] {
        disk(
            &mut s,
            &format!("file:///app/src/{folder}/page.cr"),
            &format!(
                "def render_{folder}(person : {ty})\n ECR.render(\"#{{__DIR__}}/show.ecr\")\nend"
            ),
        );
    }
    for (folder, ty) in [("b", "Guest"), ("a", "User"), ("elsewhere", "")] {
        let uri = format!("file:///app/src/{folder}/show.ecr");
        open(&mut s, &uri, "ecr", "<%= person %>");
        let target = at(&mut s, &uri, "definition", 0, 6);
        if ty.is_empty() {
            assert_eq!(target, json!([]));
        } else {
            assert_eq!(target.as_array().unwrap().len(), 1);
            assert_eq!(
                target[0]["uri"],
                format!("file:///app/src/{folder}/page.cr")
            );
            assert_eq!(
                at(&mut s, &uri, "hover", 0, 6)["contents"]["value"],
                format!("person : {ty}")
            );
        }
    }
}

#[test]
fn language_associations_keep_captures_and_searchable_code_after_close() {
    let mut s = project();
    let uri = "file:///app/views/profile.js";
    let host = "def javascript(user : User)\n  ECR.embed(\"views/profile.js\", io)\nend";
    let text = "user.name\n<%= user.name %>";
    // The template may be opened before the caller is indexed.
    open(&mut s, uri, "html.ecr", text);
    disk(&mut s, HOST, host);
    assert_eq!(at(&mut s, uri, "definition", 1, 10)[0]["uri"], MODEL);
    assert!(at(&mut s, uri, "hover", 0, 3).is_null());
    s.request(
        json!({"method":"microlite/file","params":{"uri":uri,"text":text,"languageId":"html.ecr"}}),
    );
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    open(&mut s, HOST, "crystal", host);
    let refs = query(
        &mut s,
        HOST,
        "references",
        json!({"position":{"line":0,"character":16},"context":{"includeDeclaration":false}}),
    );
    let hits = refs
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["uri"] == uri)
        .collect::<Vec<_>>();
    assert_eq!(
        hits,
        vec![&json!({"uri":uri,"range":range(1,4,8)})],
        "{refs}"
    );
}

#[test]
fn unsupported_interpolation_or_ordinary_html_cannot_supply_an_ecr_host() {
    let mut s = project();
    disk(
        &mut s,
        HOST,
        r##"def show(user : User)
  ECR.render("#{__DIR__}/#{folder}/show.ecr")
  render("views/show.html")
  Other.def_to_s("views/show.html")
end"##,
    );
    for (uri, lang) in [(VIEW, "html.ecr"), ("file:///app/views/show.html", "ecr")] {
        open(&mut s, uri, lang, "<%= user.name %>");
        assert_eq!(at(&mut s, uri, "definition", 0, 5), json!([]));
    }
}

#[test]
fn another_program_cannot_switch_a_crystal_buffer_to_ecr() {
    let mut s = project();
    let host = r#"ECR.render("views/show.html")"#;
    disk(&mut s, "file:///app/src/inactive.cr", host);
    disk(&mut s, "file:///other/src/main.cr", host);
    let uri = "file:///app/views/show.html";
    let text = "class Page; end\nPage.new # <%= something %>";
    open(&mut s, uri, "crystal", text);
    assert_eq!(at(&mut s, uri, "definition", 1, 1)[0]["uri"], uri);
}

#[test]
fn def_to_s_does_not_close_over_class_locals() {
    let mut s = project();
    disk(
        &mut s,
        HOST,
        r#"class Page
  user = Guest.new
  def user : User; User.new; end
  ECR.def_to_s("views/show.ecr")
end"#,
    );
    open(&mut s, VIEW, "html.ecr", "<%= user.name %>");
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 5)[0]["range"],
        range(2, 6, 10)
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
}

#[test]
fn callers_use_the_active_program_and_narrow_at_each_insertion() {
    let mut s = project();
    let model = r#"class Array(T)
  def each(& : T ->); end
end
class Directory
  def self.people : Array(User?); end
end
class User
  def name : String; end
end
class Guest
  def title : String; end
end"#;
    disk(&mut s, MODEL, model);
    let host = r#"def show
  Directory.people.each do |user|
    if user
      ECR.render("views/show.ecr")
    end
    ECR.render("views/profile.ecr")
  end
end"#;
    disk(&mut s, HOST, host);
    let other = "file:///app/views/profile.ecr";
    for (uri, ty) in [(VIEW, "user : User"), (other, "user : User?")] {
        open(&mut s, uri, "ecr", "<%= user.name %>");
        assert_eq!(at(&mut s, uri, "hover", 0, 5)["contents"]["value"], ty);
        assert_eq!(
            at(&mut s, uri, "definition", 0, 5),
            json!([{"uri":HOST,"range":range(1,28,32)}])
        );
    }
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    open(
        &mut s,
        MODEL,
        "crystal",
        &model.replace("Array(User?)", "Array(Guest?)"),
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : Guest"
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10), json!([]));
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":MODEL}}}));
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : User"
    );
}

#[test]
fn a_conditional_template_assignment_keeps_the_incoming_capture() {
    let mut s = project();
    disk(
        &mut s,
        HOST,
        "def show(user : User)\n ECR.render(\"views/show.ecr\")\nend",
    );
    open(
        &mut s,
        VIEW,
        "html.ecr",
        "<% if test %><% user = Guest.new %><% end %>\n<%= user %>",
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 1, 5)["contents"]["value"],
        "user : Guest | User"
    );
}

#[test]
fn version_guards_select_the_actual_renderer_when_switching_targets() {
    let mut s = Server::default();
    s.request(
        json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app",
        "microlite":{"entrypoints":[
            {"name":"old", "path":"src/entrypoint.cr", "crystalVersion":"1.18.0"},
            {"name":"new", "path":"src/entrypoint.cr", "crystalVersion":"1.22.0"}
        ]}}]}}),
    );
    disk(
        &mut s,
        ENTRY,
        r#"{% if compare_versions(Crystal::VERSION, "1.20.0") >= 0 %}
  def page(user : String)
    ECR.render("views/show.ecr")
  end
{% else %}
  def page(user : Int32)
    ECR.render("views/show.ecr")
  end
{% end %}"#,
    );
    open(&mut s, VIEW, "ecr", "<%= user %>");
    for (name, ty) in [("old", "Int32"), ("new", "String"), ("old", "Int32")] {
        s.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app","name":name}}));
        assert_eq!(
            at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
            format!("user : {ty}")
        );
    }
}

#[test]
fn reassigned_captures_keep_their_binding_for_references_and_last_write_for_f12() {
    let mut s = project();
    let host = "def show(user : User)\n  user = Guest.new\n  ECR.render(\"views/show.ecr\")\nend";
    disk(&mut s, HOST, host);
    open(&mut s, HOST, "crystal", host);
    open(&mut s, VIEW, "ecr", "<%= user.title %>");
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 5),
        json!([{"uri": HOST, "range": range(1,2,6)}])
    );
    let refs = query(
        &mut s,
        HOST,
        "references",
        json!({"position":{"line":0,"character":10},"context":{"includeDeclaration":true}}),
    );
    assert!(
        refs.as_array()
            .unwrap()
            .contains(&json!({"uri":VIEW,"range":range(0,4,8)})),
        "{refs}"
    );
}

#[test]
fn renderers_capture_joined_locals_and_external_method_results() {
    let mut s = project();
    disk(
        &mut s,
        MODEL,
        "def current : User; User.new; end\nclass User; end\nclass Guest; end",
    );
    let host = "def show\n  user = current\n  user = Guest.new if fallback\n  ECR.render(\"views/show.ecr\")\nend";
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "ecr", "<%= user %>");
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : Guest | User"
    );
    disk(
        &mut s,
        HOST,
        &host.replace("  user = Guest.new if fallback\n", ""),
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : User"
    );
}

const GENERATED: &str = "file:///app/out/card.cr";
const OUTPUT: &str =
    r#"#<loc:push>(#<loc:"views/show.ecr",1,4> obsolete.title )#<loc:pop>.to_s io"#;

#[test]
fn generated_locations_link_the_current_buffer_through_nested_wrappers() {
    let mut s = project();
    let host = r##"module UI
  macro inject(filename)
    badge = Guest.new
    {{read_file(filename).id}}
  end
  macro card(path)
    ::UI.inject({{"out/" + path}})
  end
end
def show(user : User)
  UI.card("card.cr")
end"##;
    disk(&mut s, HOST, host);
    disk(&mut s, GENERATED, OUTPUT);
    disk(&mut s, VIEW, "<%= obsolete.title %>");
    let view = "🌱<%= user.name %>\n<%= badge.title %>";
    open(&mut s, VIEW, "ecr", view);
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 7)["contents"]["value"],
        "user : ~User"
    );
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 7),
        json!([{"uri":HOST,"range":range(9,9,13)}])
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 12)[0]["uri"], MODEL);
    assert_eq!(
        at(&mut s, VIEW, "definition", 1, 6),
        json!([{"uri":HOST,"range":range(2,4,9)}])
    );
    assert_eq!(at(&mut s, VIEW, "definition", 1, 12)[0]["uri"], MODEL);
    change(&mut s, VIEW, 2, "\n💡<% row = user %>\n<%= row.na %>");
    let items = at(&mut s, VIEW, "completion", 2, 10);
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "name"),
        "{items}"
    );
    let hints = query(
        &mut s,
        VIEW,
        "inlayHint",
        json!({"range":{"start":{"line":0,"character":0},"end":{"line":2,"character":13}}}),
    );
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == ": ~User" && i["position"] == json!({"line":1,"character":8})),
        "{hints}"
    );
    change(&mut s, VIEW, 3, "\n\n🌱<%= user.name %>");
    assert_eq!(at(&mut s, VIEW, "definition", 2, 12)[0]["uri"], MODEL);
    open(
        &mut s,
        GENERATED,
        "crystal",
        &OUTPUT.replace("show.ecr", "gone.ecr"),
    );
    assert_eq!(at(&mut s, VIEW, "definition", 2, 12), json!([]));
    s.request(
        json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":GENERATED}}}),
    );
    assert_eq!(at(&mut s, VIEW, "definition", 2, 12)[0]["uri"], MODEL);
    s.request(json!({"method":"microlite/file","params":{"uri":GENERATED,"text":null}}));
    assert_eq!(at(&mut s, VIEW, "definition", 2, 12), json!([]));
}

#[test]
fn an_inline_read_splice_uses_only_exact_indexed_locations_in_the_same_project() {
    let mut s = project();
    let host = r#"def show(user : User)
  {{ read_file("out/card.cr").id }}
end"#;
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "ecr", "<%= user.name %>");
    disk(&mut s, "file:///other/out/card.cr", OUTPUT);
    for content in [
        "",
        &OUTPUT.replace("views/show", "unrelated/views/show"),
        &OUTPUT.replace("views/show", "../other/views/show"),
        &OUTPUT.replace("#<loc:pop>", ""),
        &format!("# {OUTPUT}"),
    ] {
        disk(&mut s, GENERATED, content);
        assert_eq!(
            at(&mut s, VIEW, "definition", 0, 10),
            json!([]),
            "{content}"
        );
    }
    disk(&mut s, GENERATED, OUTPUT);
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    disk(&mut s, HOST, &host.replace(".id", ".stringify"));
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10), json!([]));
}

#[test]
fn nested_wrappers_follow_the_selected_body_and_respect_shadowed_helpers() {
    let mut s = project();
    let host = r#"module Pages
  macro layout(path)
    ::ECR.render({{path}})
  end
  macro preview(item, path)
    author = {{item}}
    layout({{path}})
  end
  def self.show(user : User)
    preview(user, "views/show.ecr")
  end
end"#;
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "ecr", "<%= author.name %>");
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "author : User"
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 12)[0]["uri"], MODEL);
    change(&mut s, VIEW, 2, "<%= user.name %>");
    for call in ["ECR.render", "Other.render", "render"] {
        disk(
            &mut s,
            HOST,
            &format!(
                r#"module Other
  def self.render(path); end
end
module Pages
  module ECR
    macro render(path); 1; end
  end
  def self.render(path); end
  def self.show(user : User)
    {call}("views/show.ecr")
  end
end"#
            ),
        );
        assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]), "{call}");
    }
    disk(
        &mut s,
        HOST,
        &host.replace("::ECR.render({{path}})", "preview(nil, {{path}})"),
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]));
}

#[test]
fn a_wrapper_can_rewrite_the_filename_and_select_the_generated_source_in_memory() {
    let mut s = project();
    let host = r##"macro output(path)
  {% file = path.gsub(/\//, "__") %}
  {% file = "out/#{file.id}" %}
  {% if read_file?(file) %}
    {{ read_file(file).id }}
  {% end %}
end
def show(user : User)
  output("views/show.ecr")
end"##;
    let output = "file:///app/out/views__show.ecr";
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "ecr", "<%= user.name %>");
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10), json!([]));
    disk(&mut s, output, OUTPUT);
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    disk(&mut s, output, &OUTPUT.replace("show.ecr", "another.ecr"));
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10), json!([]));
}

#[test]
fn exact_renderers_combine_named_paths_relative_paths_and_marker_origins() {
    let mut s = project();
    disk(
        &mut s,
        HOST,
        r##"def a(user : User)
  ECR.render(filename: "views/show.ecr")
end
def b(user : Guest)
  ECR.embed(io_name: io, filename: "#{__DIR__}/../views/show.ecr")
end
def c(user : Visitor)
  {{read_file("out/card.cr").id}}
end"##,
    );
    disk(&mut s, GENERATED, OUTPUT);
    open(&mut s, VIEW, "html.ecr", "<%= user.name %>");
    let definitions = at(&mut s, VIEW, "definition", 0, 5);
    assert_eq!(definitions.as_array().unwrap().len(), 3, "{definitions}");
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : ~(Guest | User | Visitor)"
    );
    let nested = "file:///app/unrelated/views/show.ecr";
    open(&mut s, nested, "ecr", "<%= user.name %>");
    assert_eq!(at(&mut s, nested, "definition", 0, 5), json!([]));
}

#[test]
fn guards_in_a_wrapper_narrow_the_inherited_binding() {
    let mut s = project();
    disk(
        &mut s,
        HOST,
        r#"macro guarded(path)
  if user
    ECR.render({{path}})
  end
end
def page(user : User?)
  guarded("views/show.ecr")
end"#,
    );
    open(&mut s, VIEW, "ecr", "<%= user.name %>");
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : User"
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
}

#[test]
fn windows_generated_paths_normalize_before_uri_encoding() {
    let mut s = Server::default();
    let root = "file:///c%3A/work%20tree";
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":root}]}}));
    let entry = format!("{root}/main.cr");
    let view = format!("{root}/views/show.ecr");
    let generated = format!("{root}/out/card%201.cr");
    disk(
        &mut s,
        &generated,
        &OUTPUT.replace("views/show.ecr", r"C:\\work tree\\views\\show.ecr"),
    );
    open(&mut s, &view, "ecr", "<%= user %>");
    for filename in [r"out\\card 1.cr", "C:/work tree/out/card 1.cr"] {
        let host = r#"def show(user : User)
  {{read_file("FILE").id}}
end"#
            .replace("FILE", filename);
        disk(&mut s, &entry, &host);
        assert_eq!(
            at(&mut s, &view, "definition", 0, 5)[0]["uri"],
            entry,
            "{filename}"
        );
    }
}

#[test]
fn nested_views_capture_the_current_parent_block_and_drop_unreachable_cycles() {
    const PARENT: &str = "file:///app/views/list.ecr";
    let mut s = project();
    disk(
        &mut s,
        HOST,
        r#"def page(items : Rows, label : String)
  ECR.render("views/list.ecr")
end
class Rows
  def each(& : User ->); end
end"#,
    );
    let parent = "<% items.each do |row| %>\n<% user = row %>\n<%= ECR.render(\"views/show.ecr\") %>\n<% end %>";
    disk(&mut s, PARENT, parent);
    let child = "<%= user.name %>\n<%= label %>\n<%= ECR.render(\"views/list.ecr\") %>";
    open(&mut s, VIEW, "ecr", child);
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 5),
        json!([{"uri":PARENT,"range":range(1,3,7)}])
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 1, 5)["contents"]["value"],
        "label : String"
    );
    open(&mut s, PARENT, "ecr", parent);
    let refs = query(
        &mut s,
        PARENT,
        "references",
        json!({"position":{"line":1,"character":4},"context":{"includeDeclaration":false}}),
    );
    assert!(
        refs.as_array()
            .unwrap()
            .contains(&json!({"uri":VIEW,"range":range(0,4,8)})),
        "{refs}"
    );
    change(
        &mut s,
        PARENT,
        2,
        &format!("\n💡{}", parent.replace("user = row", "user = Guest.new")),
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10), json!([]));
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : Guest"
    );
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":PARENT}}}));
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    disk(&mut s, HOST, "");
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]));
}

#[test]
fn layout_yield_uses_actual_blocks_without_leaking_private_bindings() {
    let mut s = project();
    let host = r#"class Layout
  def wrap(io, &block)
    ECR.embed "views/show.ecr", io
  end
end
class Page < Layout
  def build(io)
    person = User.new
    wrap(io) { person }
  end
end
class Other
  def wrap(io, &block); end
  def build(io)
    wrap(io) { Guest.new }
  end
end"#;
    disk(&mut s, HOST, host);
    open(
        &mut s,
        VIEW,
        "ecr",
        "💎<% row = yield %>\n<%= row.name %>\n<%= person %>",
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 13)["contents"]["value"],
        "yield : User"
    );
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 13),
        json!([{"uri":HOST,"range":range(8,13,23)}])
    );
    assert_eq!(at(&mut s, VIEW, "definition", 1, 9)[0]["uri"], MODEL);
    assert_eq!(at(&mut s, VIEW, "definition", 2, 5), json!([]));
    open(
        &mut s,
        HOST,
        "crystal",
        &host.replace("{ person }", "{ Guest.new }"),
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 13)["contents"]["value"],
        "yield : Guest"
    );
    assert_eq!(at(&mut s, VIEW, "definition", 1, 9), json!([]));
}

#[test]
fn typed_uncalled_layout_and_nested_view_yields() {
    let mut s = project();
    open(&mut s, VIEW, "ecr", "<%= yield %>");
    for signature in ["-> User", "Proc(User)"] {
        let host =
            format!("def frame(&block : {signature})\n  ECR.render(\"views/show.ecr\")\nend");
        disk(&mut s, HOST, &host);
        assert_eq!(
            at(&mut s, VIEW, "hover", 0, 6)["contents"]["value"],
            "yield : User",
            "{signature}"
        );
        assert_eq!(at(&mut s, VIEW, "definition", 0, 6), json!([]));
    }
    let host = r#"def frame(&block)
  ECR.render("views/show.ecr")
end
def page(row : User)
  frame { ECR.render("views/inner.ecr") }
end"#;
    disk(&mut s, HOST, host);
    open(
        &mut s,
        "file:///app/views/inner.ecr",
        "ecr",
        "<%= row.name %>",
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 6)["contents"]["value"],
        "yield : String"
    );
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 6)[0]["range"]["start"],
        json!({"line":4,"character":8})
    );
    assert_eq!(
        at(&mut s, "file:///app/views/inner.ecr", "definition", 0, 9)[0]["uri"],
        MODEL
    );
}

#[test]
fn file_arguments_can_come_from_the_macro_body_in_a_different_file() {
    let mut s = project();
    let macros = r#"macro profile(item)
  user = {{item}}
  ECR.render("views/show.ecr")
end
macro embedded_card
  {{read_file("out/card.cr").id}}
end"#;
    disk(
        &mut s,
        ENTRY,
        &format!("{macros}\nrequire \"./user\"\nrequire \"./pages\""),
    );
    disk(&mut s, GENERATED, OUTPUT);
    disk(
        &mut s,
        HOST,
        "def show(person : User)\n  profile(person)\nend",
    );
    open(&mut s, VIEW, "ecr", "<%= user.name %>");
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : User"
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    open(
        &mut s,
        HOST,
        "crystal",
        "def show(user : Guest)\n  embedded_card\nend",
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : ~Guest"
    );
    change(
        &mut s,
        HOST,
        2,
        "def show(user : Guest)\n  embedded_card = 4\n  embedded_card\nend",
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]));
}

fn ecr_processor(s: &mut Server) {
    s.request(json!({"method":"microlite/stdlib","params":{
        "rootUri":"file:///sdk","uri":"file:///sdk/ecr/process.cr",
        "text":"require \"ecr/processor\"\nputs ECR.process_file(ARGV[0], ARGV[1])"
    }}));
}

#[test]
fn inline_sdk_processor_keeps_caller_scope_across_unsaved_and_incomplete_template_edits() {
    let mut s = project();
    let host = r#"def show(user : User)
  {{ run("ecr/process", "views/./show.ecr", "sink") }}
end"#;
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "ecr", "<%= user.name %>");
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]));
    ecr_processor(&mut s);
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 5),
        json!([{"uri":HOST,"range":range(0,9,13)}])
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : User"
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    change(&mut s, VIEW, 2, "\n👋<%= user.");
    let labels = |s: &mut Server| {
        at(s, VIEW, "completion", 1, 11)
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].clone())
            .collect::<Vec<_>>()
    };
    assert!(labels(&mut s).contains(&json!("name")));
    open(&mut s, HOST, "crystal", &host.replace("User", "Guest"));
    assert!(labels(&mut s).contains(&json!("title")));
    assert!(!labels(&mut s).contains(&json!("name")));
    change(&mut s, HOST, 2, &host.replace("show.ecr", "other.ecr"));
    assert_eq!(at(&mut s, VIEW, "definition", 1, 7), json!([]));
}

#[test]
fn wrapper_sdk_processor_preserves_local_bindings_and_computes_the_exact_template_path() {
    let mut s = project();
    ecr_processor(&mut s);
    let host = r##"macro card(which)
  user = Guest.new
  {{ run("ecr/process", "views/#{which.id}.ecr", "io") }}
end
def show(parent : User)
  card(:show)
end"##;
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "ecr", "<%= user.title %>\n<%= parent.name %>");
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 5),
        json!([{"uri":HOST,"range":range(1,2,6)}])
    );
    assert_eq!(
        at(&mut s, VIEW, "hover", 0, 5)["contents"]["value"],
        "user : Guest"
    );
    assert_eq!(
        at(&mut s, VIEW, "definition", 1, 5),
        json!([{"uri":HOST,"range":range(4,9,15)}])
    );
    let other = "file:///app/unrelated/views/show.ecr";
    open(&mut s, other, "ecr", "<%= user.title %>");
    assert_eq!(at(&mut s, other, "definition", 0, 5), json!([]));
    disk(&mut s, HOST, &host.replace("card(:show)", "card(:index)"));
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]));
}

#[test]
fn transformed_and_shadowed_generators_do_not_grant_access_to_the_caller() {
    let mut s = project();
    ecr_processor(&mut s);
    open(&mut s, VIEW, "ecr", "<%= user.name %>");
    let host = r#"def show(user : User)
  {{ run("ecr/process", "views/show.ecr", "io") }}
end"#;
    for source in [
        host.replace(") }}", ").stringify }}"),
        host.replace("ecr/process", "./ecr/process"),
        host.replace(", \"io\"", ""),
        host.replace("views/show.ecr", "../views/show.ecr"),
    ] {
        disk(&mut s, HOST, &source);
        assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]), "{source}");
    }
    disk(&mut s, HOST, host);
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5)[0]["uri"], HOST);
    let shadow = "file:///app/lib/ecr/process.cr";
    disk(&mut s, shadow, "puts ARGV[0]");
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]));
    let requests = s
        .request(json!({"id":1,"method":"microlite/macroRequests","params":{}}))
        .unwrap();
    assert_eq!(requests["result"], json!([]));
    s.request(json!({"method":"microlite/file","params":{"uri":shadow,"text":null}}));
    assert_eq!(at(&mut s, VIEW, "definition", 0, 5)[0]["uri"], HOST);
}

#[test]
fn delayed_processor_splices_capture_block_locals_and_ignore_non_insertions() {
    let mut s = project();
    ecr_processor(&mut s);
    let host = r#"macro paint(path)
  String.build do |io|
    \{{ run("ecr/process", {{path}}, "io") }}
  end
end
def page(rows : Rows)
  rows.each do |user|
    paint("views/show.ecr")
  end
end
class Rows
  def each(& : User ->); end
end"#;
    disk(&mut s, HOST, host);
    open(&mut s, VIEW, "ecr", "<%= user.name %>");
    assert_eq!(
        at(&mut s, VIEW, "definition", 0, 5),
        json!([{"uri":HOST,"range":range(6,16,20)}])
    );
    assert_eq!(at(&mut s, VIEW, "definition", 0, 10)[0]["uri"], MODEL);
    for body in [
        r#"{{ run("ecr/process", path, "io").stringify }}"#,
        r#"{% ignored = run("ecr/process", path, "io") %}nil"#,
        r#"{% if false %}{{ run("ecr/process", path, "io") }}{% end %}"#,
    ] {
        let source = host.replace(r#"\{{ run("ecr/process", {{path}}, "io") }}"#, body);
        disk(&mut s, HOST, &source);
        assert_eq!(at(&mut s, VIEW, "definition", 0, 5), json!([]), "{body}");
    }
}
