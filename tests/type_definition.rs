use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";
const LIB: &str = "file:///app/model.cr";
const MODEL: &str = r#"class User; end
class Guest; end
struct Nil; end
class Box(T)
  def item : T; end
end
class String; end
struct Int32; end
class Array(T)
  def each(& : T ->); end
end
struct Tuple; end
struct NamedTuple; end
module People
  class Editor; end
  alias Writer = Editor
end
enum Color
  Red
end
def find(id : Int32) : User; end
def find(id : String) : Guest; end
def choose(flag); flag ? User.new : unresolved; end
"#;

fn send(s: &mut Server, method: &str, params: Value) -> Value {
    let mut reply = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(reply["error"].is_null(), "{reply}");
    reply["result"].take()
}

fn project() -> Server {
    let mut s = Server::default();
    let init = send(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app"}]}),
    );
    assert_eq!(init["capabilities"]["typeDefinitionProvider"], true);
    s.index_source(LIB, Some(MODEL), None);
    s
}

fn open(s: &mut Server, uri: &str, raw: &str) -> Value {
    let (left, right) = raw.split_once('¦').unwrap();
    send(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"version":1,"text":format!("{left}{right}")}}),
    );
    json!({"textDocument":{"uri":uri},"position":{
        "line":left.matches('\n').count(), "character":left.rsplit('\n').next().unwrap().encode_utf16().count()
    }})
}

fn query(s: &mut Server, params: &Value) -> Value {
    send(s, "textDocument/typeDefinition", params.clone())
}

fn location(uri: &str, line: usize, col: usize, width: usize) -> Value {
    json!({"uri":uri,"range":{"start":{"line":line,"character":col},"end":{"line":line,"character":col+width}}})
}

fn expected(names: &[&str]) -> Value {
    Value::Array(
        names
            .iter()
            .map(|name| {
                let (line, text) = MODEL
                    .lines()
                    .enumerate()
                    .find(|(_, line)| line.contains(name))
                    .unwrap();
                location(LIB, line, text.find(name).unwrap(), name.len())
            })
            .collect(),
    )
}

fn check(raw: &str, names: &[&str]) {
    let mut s = project();
    let params = open(&mut s, MAIN, &format!("require \"./model\"\n{raw}"));
    assert_eq!(query(&mut s, &params), expected(names), "{raw}");
}

#[test]
fn variables_and_fields_follow_the_same_flow_as_hover() {
    for raw in [
        "us¦er = User.new",
        "user = User.new\nus¦er",
        "user = User.new\n[user¦]",
        "user = User.new\n[user, ¦user]",
        "def run(us¦er : User); end",
        "def run(user : User); us¦er; end",
        "def run(user : User?); return unless user; us¦er; end",
        "class Row\n  def initialize(@person : User); end\n  def name; @per¦son; end\nend",
        "people = [User.new]\npeople.each { |item| it¦em }",
        "user = User.new\n\"#{us¦er}\"",
        "def run(user : User); user¦; end",
        "user = User.new\n¦user.",
        "DEFAULT = User.new\nDEF¦AULT",
    ] {
        check(raw, &["User"]);
    }
}

#[test]
fn calls_use_the_selected_result_and_declarations_keep_their_own_overload() {
    check("fi¦nd(1)", &["User"]);
    check("fi¦nd(\"index\")", &["Guest"]);
    check("User.n¦ew", &["User"]);
    check(
        "def get; Guest.new; end\ndef g¦et(x); User.new; end",
        &["User"],
    );
    check("def g¦et : User; unresolved; end", &["User"]);
    check("def run(box : Box(User)); box.it¦em; end", &["User"]);
    check("Color::R¦ed", &["Color"]);
    check("lib C\n  fun ge¦t : Int32\nend", &["Int32"]);
    check(
        "abstract class Repo\n  abstract def lo¦ad : User\nend",
        &["User"],
    );
    let mut s = project();
    let params = open(&mut s, MAIN, "class Manager; def current; se¦lf; end; end");
    assert_eq!(query(&mut s, &params), json!([location(MAIN, 0, 6, 7)]));
}

#[test]
fn partial_unions_keep_known_arms_and_applied_types_jump_to_the_outer_declaration() {
    check("cho¦ose(true)", &["User"]);
    check("def run(account : User?); ac¦count; end", &["User", "Nil"]);
    check("def run(a : User | Guest); ¦a; end", &["Guest", "User"]);
    check("def run(a : User.class); ¦a; end", &["User"]);
    check("def run(a : Box(User) | Box(Guest)); ¦a; end", &["Box"]);
    check("def run(a : Box(User | Guest)); ¦a; end", &["Box"]);
    check("pair = {User.new, Guest.new}\npa¦ir", &["Tuple"]);
    check("pair = {first: User.new}\npa¦ir", &["NamedTuple"]);
    check("people = [User.new]\npe¦ople", &["Array"]);
}

#[test]
fn paths_respect_the_selected_segment_and_follow_aliases_only_for_type_navigation() {
    check("Peo¦ple::Editor.new", &["People"]);
    check("People::Edit¦or.new", &["Editor"]);
    check("People::Wri¦ter.new", &["Editor"]);
    check("def show(a : People::Writer); ¦a; end", &["Editor"]);
    let mut s = project();
    let params = open(
        &mut s,
        MAIN,
        "require \"./model\"\nalias Model = User\nalias Record = Model\nRec¦ord",
    );
    assert_eq!(query(&mut s, &params), expected(&["User"]));
    assert_eq!(
        send(&mut s, "textDocument/definition", params),
        json!([location(MAIN, 2, 6, 6)])
    );
}

#[test]
fn literals_have_types_but_trivia_unknowns_and_named_labels_do_not() {
    check("n = ¦3", &["Int32"]);
    check("n = \"Us¦er\"", &["String"]);
    check("n = ¦\"User\"", &["String"]);
    check("def run(user); us¦er; end", &[]);
    check("def run(id : User); find(i¦d: id); end", &[]);
    check("# Us¦er", &[]);
    check("[1, # Us¦er\n2]", &[]);
    check("user = User.new\n{it¦em: user}", &[]);
    check("require \"./mod¦el\"", &[]);
    check("not_def¦ined", &[]);
    check("def run(x : Undeclared); ¦x; end", &[]);
    check("¦", &[]);
}

#[test]
fn unsaved_imports_replace_cached_types_and_ranges_in_utf16() {
    let mut s = project();
    let params = open(&mut s, MAIN, "require \"./model\"\r\n\"😀\"; fi¦nd(1)");
    assert_eq!(query(&mut s, &params), expected(&["User"]));
    open(
        &mut s,
        LIB,
        "\"😀\"; class Person; end\r\ndef find(id : Int32) : Person; end¦",
    );
    assert_eq!(query(&mut s, &params), json!([location(LIB, 0, 12, 6)]));
    send(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":LIB}}),
    );
    assert_eq!(query(&mut s, &params), expected(&["User"]));
}

#[test]
fn template_captures_use_each_renderer_and_ignore_markup() {
    let mut s = project();
    let view = "file:///app/page.ecr";
    s.index_source(
        MAIN,
        Some(
            r#"require "./model"
def page(who : User); ECR.render("page.ecr"); end
def page(who : Guest); ECR.render("page.ecr"); end
def copy(who : User); ECR.render("page.ecr"); end
"#,
        ),
        None,
    );
    let params = open(&mut s, view, "😀 <%= wh¦o %>");
    let hits = query(&mut s, &params);
    let locations = hits.as_array().unwrap();
    assert_eq!(locations.len(), 2, "{hits}");
    for hit in expected(&["User", "Guest"]).as_array().unwrap() {
        assert!(locations.contains(hit));
    }
    let params = open(&mut s, view, "<span>wh¦o</span>");
    assert_eq!(query(&mut s, &params), json!([]));
}

#[test]
fn macro_types_use_the_sdk_api_without_colliding_with_runtime_names() {
    const API: &str = "file:///sdk/compiler/crystal/macros.cr";
    let mut s = project();
    s.index_stdlib(
        API,
        Some(
            r#"module Crystal::Macros
  class ASTNode
    def id : MacroId; end
  end
  class MacroId; end
end"#,
        ),
        Some("file:///sdk"),
    );
    for (body, line, width) in [
        ("{{ ar¦g }}", 1, 7),
        ("{{ arg.i¦d }}", 4, 7),
        ("{% if arg.is_a?(Macro¦Id) %}{% end %}", 4, 7),
    ] {
        let params = open(
            &mut s,
            MAIN,
            &format!("class ASTNode; end\nclass MacroId; end\nmacro show(arg)\n  {body}\nend"),
        );
        assert_eq!(
            query(&mut s, &params),
            json!([location(API, line, 8, width)]),
            "{body}"
        );
    }
}

#[test]
fn reopened_types_include_distinct_visible_declarations_only() {
    let mut s = project();
    s.index_source("file:///app/other.cr", Some("class User; end"), None);
    let params = open(
        &mut s,
        MAIN,
        "require \"./model\"\nclass User; end\ndef run(a : User | User.class); ¦a; end",
    );
    let hits = query(&mut s, &params);
    let locations = hits.as_array().unwrap();
    assert_eq!(locations.len(), 2, "{hits}");
    assert!(locations.contains(&expected(&["User"])[0]));
    assert!(locations.contains(&location(MAIN, 1, 6, 4)));

    let params = open(
        &mut s,
        MAIN,
        "require \"./model\"\nmodule Nested\n class User; end\n def run(account : User); ac¦count; end\nend",
    );
    assert_eq!(query(&mut s, &params), json!([location(MAIN, 2, 7, 4)]));
}

#[test]
fn included_types_resolve_in_annotations_and_member_calls() {
    let mut s = project();
    s.index_source(
        LIB,
        Some(
            "module Crystal
  class NamedTupleLiteral
    def entries : String; end
  end
end",
        ),
        None,
    );
    let source = r#"require "./model"
class Visitor
  include Crystal
  def visit(node : NamedTupleLiteral)
    node.entries
  end
end"#;
    let pos = open(
        &mut s,
        MAIN,
        &source.replace("NamedTupleLiteral", "Named¦TupleLiteral"),
    );
    let def = send(&mut s, "textDocument/definition", pos);
    assert_eq!(def, json!([location(LIB, 1, 8, 17)]));
    let pos = open(
        &mut s,
        MAIN,
        &source.replace("node.entries", "node.ent¦ries"),
    );
    let hover = send(&mut s, "textDocument/hover", pos);
    assert_eq!(hover["contents"]["value"], "def entries : String");
    let pos = open(
        &mut s,
        MAIN,
        &source.replace("node.entries", "no¦de.entries"),
    );
    assert_eq!(query(&mut s, &pos), def);
}

#[test]
fn local_types_shadow_includes_which_shadow_enclosing_types() {
    let mut s = project();
    let lib = "module Types
  class Item; end
end
module Shared
  include Types
end
class Base
  class Item; end
end
class Item; end";
    s.index_source(LIB, Some(lib), None);
    for (body, prefix, target) in [
        ("include Shared", "", location(LIB, 1, 8, 4)),
        ("extend Shared", "", location(LIB, 7, 8, 4)),
        ("include Shared", "::", location(LIB, 9, 6, 4)),
        (
            "include Shared\n    class Item; end",
            "",
            location(MAIN, 5, 10, 4),
        ),
    ] {
        let source = format!(
            r#"require "./model"
module App
  class Item; end
  class Visitor < Base
    {body}
    def visit(node : {prefix}It¦em); end
  end
end"#
        );
        let pos = open(&mut s, MAIN, &source);
        assert_eq!(
            send(&mut s, "textDocument/definition", pos),
            json!([target]),
            "{source}"
        );
    }
}

#[test]
fn generic_field_navigation_requires_agreement_across_union_arms() {
    let source = r#"class Pool(T)
  @item : T
  def read
    @it¦em
  end
end
class Client
  @pool : Pool(User)
"#;
    let comment = source.replace("def read", "def read\n    # forall is not a declaration");
    check(&format!("{comment}end"), &["User"]);
    let union = source.replace("Pool(User)", "Bool | Pool(User)");
    check(&format!("{union}end"), &["User"]);
    check(&format!("{source}  @other : Pool(Guest) | Bool\nend"), &[]);
    check(
        &format!("{source}  @other : Bool | Pool(User)\nend"),
        &["User"],
    );
    check(
        &format!("{source}  @other : Array(Pool(Guest))\nend"),
        &["User"],
    );
}

#[test]
fn aliased_constructor_fields_contribute_to_specialization() {
    let source = r#"class Pool(T)
  @item : T
  def read
    @it¦em
  end
end
alias OtherPool = Pool(Guest)
class Client
  def initialize(@pool : Pool(User), @other : OtherPool); end
end"#;
    check(source, &[]);
    check(&source.replace("Pool(Guest)", "Pool(User)"), &["User"]);
}
