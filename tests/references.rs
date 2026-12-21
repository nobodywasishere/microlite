use microlite::Server;
use serde_json::{Value, json};

const ENTRY: &str = "file:///app/main.cr";
const MODEL: &str = "file:///app/model.cr";
const VIEW: &str = "file:///app/row.html.ecr";
const TYPES: &str =
    "class Post\n  def title\n    1\n  end\nend\nclass Other\n  def title\n    2\n  end\nend";
const CALLER: &str = "require \"./model\"\r\ndef print(p : Post)\r\n  p.title\r\n  Other.new.title\r\n  ECR.render(\"row.html.ecr\")\r\nend\r\n";

fn workspace() -> Server {
    let mut server = Server::default();
    server.request(
        json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}),
    );
    disk(&mut server, MODEL, TYPES);
    disk(&mut server, ENTRY, CALLER);
    disk(&mut server, VIEW, "💎 title <%# p.title %><%= p.title %>");
    server
}

fn disk(server: &mut Server, uri: &str, text: &str) {
    server.index_source(uri, Some(text), None);
}

fn open(server: &mut Server, uri: &str, text: &str) {
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri, "text":text, "version":7}}}));
}

fn location(uri: &str, line: usize, start: usize, end: usize) -> Value {
    json!({"uri":uri,"range":{"start":{"line":line,"character":start},"end":{"line":line,"character":end}}})
}

fn refs(server: &mut Server, uri: &str, line: usize, column: usize, include: bool) -> Vec<Value> {
    let response = server
        .request(json!({"id":1, "method":"textDocument/references","params":{
            "textDocument":{"uri":uri},"position":{"line":line,"character":column},
            "context":{"includeDeclaration": include}
        }}))
        .unwrap();
    response["result"]
        .as_array()
        .unwrap_or_else(|| panic!("{response}"))
        .clone()
}

#[test]
fn declaration_finds_closed_callers_and_templates_with_distinct_receiver_types() {
    let mut server = workspace();
    open(&mut server, MODEL, TYPES);
    let calls = refs(&mut server, MODEL, 1, 8, false);
    assert_eq!(calls, [location(ENTRY, 2, 4, 9), location(VIEW, 0, 29, 34)]);
    open(&mut server, ENTRY, CALLER);
    let hits = refs(&mut server, ENTRY, 2, 4, true);
    assert_eq!(hits.len(), 3);
    assert!(hits.contains(&location(MODEL, 1, 6, 11)));
    assert_eq!(
        refs(&mut server, ENTRY, 3, 13, false),
        [location(ENTRY, 3, 12, 17)]
    );
    open(&mut server, VIEW, "💎 title <%# p.title %><%= p.title %>");
    assert_eq!(refs(&mut server, VIEW, 0, 30, false), calls);
    assert!(refs(&mut server, VIEW, 0, 4, true).is_empty());
    assert!(refs(&mut server, VIEW, 0, 17, true).is_empty());
}

#[test]
fn unsaved_edits_supersede_disk_and_closing_or_deleting_restores_the_right_hits() {
    let mut server = workspace();
    open(&mut server, MODEL, TYPES);
    open(&mut server, ENTRY, &CALLER.replace("p.title", "p.value"));
    disk(&mut server, VIEW, "<p>p.title</p>");
    assert!(refs(&mut server, MODEL, 1, 6, false).is_empty());
    server
        .request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":ENTRY}}}));
    assert_eq!(
        refs(&mut server, MODEL, 1, 6, false),
        [location(ENTRY, 2, 4, 9)]
    );
    server.index_source(ENTRY, None, None);
    assert!(refs(&mut server, MODEL, 1, 6, false).is_empty());
}

#[test]
fn locals_follow_assignments_and_interpolation_but_not_shadowing_or_text() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "def run(item)\n  item = item\n  [1].each { |item| item }\n  \"item #{item}\" # item\nend\ndef other(item)\n  item\nend",
    );
    let uses = [
        location(ENTRY, 1, 2, 6),
        location(ENTRY, 1, 9, 13),
        location(ENTRY, 3, 10, 14),
    ];
    for (line, col) in [(0, 8), (1, 2), (1, 11), (3, 10)] {
        assert_eq!(refs(&mut server, ENTRY, line, col, false), uses);
    }
    assert_eq!(
        refs(&mut server, ENTRY, 2, 21, false),
        [location(ENTRY, 2, 20, 24)]
    );
    assert!(refs(&mut server, ENTRY, 3, 4, true).is_empty());
}

#[test]
fn namespace_segments_and_overloads_keep_distinct_identities() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "module App\n  class Model\n  end\nend\nApp::Model.new\ndef pick(x : Int32)\nend\ndef pick(x : String)\nend\npick(1)\npick(\"x\")",
    );
    assert_eq!(
        refs(&mut server, ENTRY, 0, 8, false),
        [location(ENTRY, 4, 0, 3)]
    );
    assert_eq!(
        refs(&mut server, ENTRY, 1, 9, false),
        [location(ENTRY, 4, 5, 10)]
    );
    assert_eq!(
        refs(&mut server, ENTRY, 5, 5, false),
        [location(ENTRY, 9, 0, 4)]
    );
    assert_eq!(
        refs(&mut server, ENTRY, 7, 5, false),
        [location(ENTRY, 10, 0, 4)]
    );
}

#[test]
fn unopened_dependencies_are_resolved_per_program_and_stdlib_is_searchable_from_workspace() {
    let mut server = Server::default();
    server.index_stdlib(
        "file:///sdk/string.cr",
        Some("class String\n  def ready?\n  end\nend"),
        Some("file:///sdk"),
    );
    open(&mut server, ENTRY, "\"abc\".ready?");
    disk(
        &mut server,
        "file:///app/other.cr",
        "class String\n  def other\n  end\nend\n\"x\".ready?",
    );
    assert_eq!(
        refs(&mut server, ENTRY, 0, 7, true),
        [
            location(ENTRY, 0, 6, 12),
            location("file:///app/other.cr", 4, 4, 10),
            location("file:///sdk/string.cr", 1, 6, 12)
        ]
    );
}

fn rename(server: &mut Server, uri: &str, line: usize, column: usize, new: Option<&str>) -> Value {
    let method = if new.is_some() {
        "rename"
    } else {
        "prepareRename"
    };
    server.request(json!({"id":3,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":uri},"position":{"line":line,"character":column},"newName":new}})).unwrap()
}

#[test]
fn rename_returns_one_versioned_edit_for_every_certain_reference_including_ecr() {
    let mut server = workspace();
    open(&mut server, ENTRY, CALLER);
    let prep = rename(&mut server, ENTRY, 2, 6, None);
    assert_eq!(
        prep["result"],
        json!({"placeholder":"title","range":location(ENTRY,2,4,9)["range"]})
    );
    let reply = rename(&mut server, ENTRY, 2, 6, Some("caption"));
    let edits = reply["result"]["documentChanges"]
        .as_array()
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(edits.len(), 3);
    for (edit, (uri, version, line, col)) in edits.iter().zip([
        (ENTRY, Some(7), 2, 4),
        (MODEL, None, 1, 6),
        (VIEW, None, 0, 29),
    ]) {
        assert_eq!(
            *edit,
            json!({
                "textDocument":{"uri":uri,"version":version},
                "edits":[{"range":location(uri,line,col,col+5)["range"],"newText":"caption"}]
            })
        );
    }
    // Planning a rename is read-only.
    assert_eq!(refs(&mut server, ENTRY, 2, 6, true).len(), 3);
}

#[test]
fn an_active_scan_answers_project_queries_but_blocks_rename() {
    let mut server = workspace();
    open(&mut server, ENTRY, CALLER);
    let at = json!({"textDocument":{"uri":ENTRY},"position":{"line":2,"character":6},
        "range":{"start":{"line":2,"character":0},"end":{"line":2,"character":9}},
        "context":{"includeDeclaration":true},"query":"Post","newName":"caption"});
    server.begin_indexing();
    for method in [
        "textDocument/hover",
        "textDocument/definition",
        "textDocument/typeDefinition",
        "textDocument/implementation",
        "textDocument/completion",
        "textDocument/signatureHelp",
        "textDocument/inlayHint",
        "textDocument/references",
        "textDocument/documentHighlight",
        "textDocument/documentLink",
        "workspace/symbol",
        "textDocument/documentSymbol",
        "textDocument/foldingRange",
        "textDocument/diagnostic",
    ] {
        let response = server
            .request(json!({"id":2,"method":method,"params":at}))
            .unwrap();
        assert!(response.get("result").is_some(), "{method}: {response}");
        if method == "textDocument/completion" {
            assert_eq!(response["result"]["isIncomplete"], true);
            assert!(response["result"]["items"].is_array());
        }
    }
    // A rename from a partial index could miss edits.
    for method in ["textDocument/prepareRename", "textDocument/rename"] {
        let response = server
            .request(json!({"id":1,"method":method,"params":at}))
            .unwrap();
        assert_eq!(response["error"]["code"], -32803, "{method}: {response}");
    }
    server.finish_indexing(true);
    let completed = server
        .request(json!({"id":3,"method":"textDocument/completion","params":at}))
        .unwrap();
    assert!(completed["result"].is_array(), "{completed}");
    assert_eq!(refs(&mut server, ENTRY, 2, 6, true).len(), 3);
}

#[test]
fn incomplete_scans_do_not_finalize_require_candidates_or_allow_rename() {
    let mut server = workspace();
    open(&mut server, ENTRY, CALLER);
    let at = json!({"textDocument":{"uri":ENTRY},"position":{"line":0,"character":13}});
    let completion = |server: &mut Server| {
        server
            .request(json!({"id":1,"method":"textDocument/completion","params":at}))
            .unwrap()["result"]
            .clone()
    };
    let expected = completion(&mut server);
    assert!(!expected.as_array().unwrap().is_empty());
    server.begin_indexing();
    assert_eq!(completion(&mut server)["items"], expected);
    server.finish_indexing(false);
    assert_eq!(completion(&mut server)["isIncomplete"], true);
    assert_eq!(
        rename(&mut server, ENTRY, 2, 6, None)["error"]["code"],
        -32803
    );
}

#[test]
fn rename_rechecks_a_changed_workspace_and_never_returns_a_partial_edit() {
    let mut server = workspace();
    open(&mut server, MODEL, TYPES);
    assert!(rename(&mut server, MODEL, 1, 7, None)["result"].is_object());
    server.begin_indexing();
    assert_eq!(
        rename(&mut server, MODEL, 1, 7, Some("caption"))["error"]["code"],
        -32803
    );
    server.finish_indexing(true);
    for bad in [
        "def render(p)\n  p.title\nend",
        "def render(p : Post | Other)\n  p.title\nend",
        "Post.new.title(",
    ] {
        open(&mut server, ENTRY, &format!("{CALLER}{bad}\n"));
        let reply = rename(&mut server, MODEL, 1, 7, Some("caption"));
        assert!(
            reply.get("result").is_none() && reply["error"]["code"] == -32803,
            "{bad}: {reply}"
        );
    }
    open(&mut server, ENTRY, CALLER);
    assert!(rename(&mut server, MODEL, 1, 7, Some("heading"))["result"].is_object());
}

#[test]
fn rename_local_leaves_named_arguments_stable_and_refuses_capture() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "def show(item : String)\n  count = 1\n  item\nend\nshow(item: \"hi\")",
    );
    let reply = rename(&mut server, ENTRY, 2, 4, Some("value"));
    let edits = reply["result"]["documentChanges"][0]["edits"]
        .as_array()
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(edits.len(), 2);
    assert!(
        edits.contains(&json!({"range":location(ENTRY,0,9,13)["range"],"newText":"item value"}))
    );
    assert!(edits.contains(&json!({"range":location(ENTRY,2,2,6)["range"],"newText":"value"})));
    for name in [
        "count",
        "item",
        "Value",
        "end",
        "false",
        "it?",
        "@new",
        "two words",
        "1foo",
        "",
        ")\nend",
        "_",
    ] {
        let reply = rename(&mut server, ENTRY, 2, 2, Some(name));
        assert_eq!(reply["error"]["code"], -32803, "{name}: {reply}");
    }
}

#[test]
fn rename_respects_constant_paths_and_only_replaces_the_selected_segment() {
    let mut server = Server::default();
    disk(
        &mut server,
        MODEL,
        "module Catalog\n  class Post\n  end\nend",
    );
    open(
        &mut server,
        ENTRY,
        "require \"./model\"\nCatalog::Post.new\n# Catalog::Post",
    );
    for (column, name, start, end) in [(2, "Library", 0, 7), (10, "Item", 9, 13)] {
        let reply = rename(&mut server, ENTRY, 1, column, Some(name));
        let changes = &reply["result"]["documentChanges"];
        assert_eq!(
            changes[0]["edits"],
            json!([{"range":location(ENTRY,1,start,end)["range"],"newText":name}]),
            "{reply}"
        );
        assert_eq!(changes[1]["textDocument"]["uri"], MODEL);
        assert_eq!(
            rename(&mut server, ENTRY, 1, column, Some("lower"))["error"]["code"],
            -32803
        );
    }
}

#[test]
fn reject_generated_ambiguous_conflicting_and_stdlib_targets() {
    for (source, line, column, new) in [
        (
            "class User\n  getter title : String\nend\nUser.new.title",
            3,
            10,
            "name",
        ),
        (
            "def f(x : Int32)\nend\ndef f(x : String)\nend\nf(2)",
            4,
            0,
            "g",
        ),
        ("class A\nend\nclass A\nend\nA.new", 0, 6, "B"),
        ("def old\nend\ndef taken\nend", 0, 5, "taken"),
        (
            "def old\nend\ndef test\n  local = 1\n  old\nend",
            0,
            5,
            "local",
        ),
        (
            "class User\n  def initialize\n  end\nend\nUser.new",
            4,
            6,
            "build",
        ),
        ("class User\nend\nUser.new", 2, 6, "build"),
        ("class A\nend\nclass B\nend", 0, 6, "B"),
        ("# old", 0, 2, "updated"),
    ] {
        let mut server = Server::default();
        open(&mut server, ENTRY, source);
        let reply = rename(&mut server, ENTRY, line, column, Some(new));
        assert_eq!(reply["error"]["code"], -32803, "{source}: {reply}");
    }
    let mut server = Server::default();
    server.index_stdlib(
        "file:///sdk/string.cr",
        Some("class String\n  def ready?\n  end\nend"),
        Some("file:///sdk"),
    );
    open(&mut server, ENTRY, "\"abc\".ready?");
    assert_eq!(
        rename(&mut server, ENTRY, 0, 7, None)["error"]["code"],
        -32803
    );
    assert_eq!(
        rename(&mut server, ENTRY, 0, 7, Some("ok?"))["error"]["code"],
        -32803
    );
}

#[test]
fn repeated_reference_results_follow_overlay_edits_imports_and_new_callers() {
    let mut server = workspace();
    open(&mut server, MODEL, TYPES);
    let count = |s: &mut Server| refs(s, MODEL, 1, 8, false).len();
    for _ in 0..2 {
        assert_eq!(count(&mut server), 2);
        assert_eq!(refs(&mut server, MODEL, 1, 8, true).len(), 3);
    }
    open(&mut server, ENTRY, CALLER);
    assert_eq!(count(&mut server), 2);
    server.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":ENTRY,"version":8},
        "contentChanges":[{"text":CALLER.replace("p.title","p.inspect")}]
    }}));
    assert_eq!(count(&mut server), 1);
    server
        .request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":ENTRY}}}));
    assert_eq!(count(&mut server), 2);
    disk(
        &mut server,
        "file:///app/more.cr",
        "require \"./model\"\nPost.new.title\n",
    );
    assert_eq!(count(&mut server), 3);
    disk(&mut server, ENTRY, "# no imports");
    assert_eq!(count(&mut server), 1);
    disk(
        &mut server,
        "file:///app/more.cr",
        "require \"./model\"\nPost.new.title # edited\n",
    );
    assert_eq!(count(&mut server), 1);
    disk(
        &mut server,
        "file:///app/more.cr",
        "require \"./model\"\nPost.new.inspect\n",
    );
    assert_eq!(count(&mut server), 0);
}

#[test]
fn branch_local_is_one_binding_across_writes_and_the_join() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "def f(a)\n if a\n  x = 1\n else\n  x = 2\n end\n x\nend\n",
    );
    for (row, col) in [(2, 2), (4, 2), (6, 1)] {
        let uses = refs(&mut server, ENTRY, row, col, false);
        assert_eq!(uses, [location(ENTRY, 4, 2, 3), location(ENTRY, 6, 1, 2)]);
        let reply = rename(&mut server, ENTRY, row, col, Some("number"));
        assert_eq!(
            reply["result"]["documentChanges"][0]["edits"]
                .as_array()
                .unwrap()
                .len(),
            3,
            "{reply}"
        );
    }
}

#[test]
fn shorthand_references_preserve_the_ampersand_and_dot() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "class Item\n def run; end\nend\ndef visit(& : Item ->); end\nvisit(&.run)\n",
    );
    assert_eq!(
        refs(&mut server, ENTRY, 1, 6, false),
        [location(ENTRY, 4, 8, 11)]
    );
    assert_eq!(
        rename(&mut server, ENTRY, 4, 9, None)["result"],
        json!({"range":location(ENTRY,4,8,11)["range"],"placeholder":"run"})
    );
    let reply = rename(&mut server, ENTRY, 1, 6, Some("start"));
    assert_eq!(
        reply["result"]["documentChanges"][0]["edits"][0],
        json!({"range":location(ENTRY,4,8,11)["range"],"newText":"start"})
    );
}

#[test]
fn never_leave_hidden_references_behind_in_opaque_macro_bodies() {
    for body in [
        "{% if true %} Item.new {% end %}",
        "macro build\n Item.new\nend",
    ] {
        let mut server = Server::default();
        open(&mut server, ENTRY, &format!("class Item\nend\n{body}"));
        assert_eq!(
            rename(&mut server, ENTRY, 0, 7, Some("Entry"))["error"]["code"],
            -32803
        );
    }
}

#[test]
fn rename_checks_both_spellings_in_responds_to_predicates() {
    for probe in [":title", ":\"title\"", ":caption"] {
        let mut server = Server::default();
        open(&mut server, MODEL, TYPES);
        disk(
            &mut server,
            ENTRY,
            &format!("require \"./model\"\nPost.new.responds_to?({probe})"),
        );
        let reply = rename(&mut server, MODEL, 1, 7, Some("caption"));
        assert_eq!(reply["error"]["code"], -32803, "{probe}: {reply}");
    }
    let mut server = Server::default();
    open(&mut server, MODEL, TYPES);
    disk(
        &mut server,
        ENTRY,
        "require \"./model\"\nPost.new.responds_to?(:title?)\nlog(:title)\n# responds_to?(:caption)",
    );
    let reply = rename(&mut server, MODEL, 1, 7, Some("caption"));
    assert!(reply["result"].is_object(), "{reply}");
}

#[test]
fn one_search_resolves_a_shared_import_with_each_callers_flags() {
    let mut server = Server::default();
    server.request(json!({"method":"initialize","params":{"workspaceFolders":[
        {"uri":"file:///app/a","microlite":{"entrypoints":[{"path":"main.cr","flags":["preview"]}]}},
        {"uri":"file:///app/b"}
    ]}}));
    let preview = "file:///app/preview.cr";
    let stable = "file:///app/stable.cr";
    let first = "file:///app/a/main.cr";
    let second = "file:///app/b/main.cr";
    for uri in [preview, stable] {
        open(&mut server, uri, "class Widget\n  def draw\n  end\nend");
    }
    disk(
        &mut server,
        "file:///app/shared.cr",
        "{% if flag?(:preview) %}\nrequire \"./preview\"\n{% else %}\nrequire \"./stable\"\n{% end %}",
    );
    for uri in [first, second] {
        disk(&mut server, uri, "require \"../shared\"\nWidget.new.draw");
    }
    for (target, caller) in [(preview, first), (stable, second)] {
        assert_eq!(
            refs(&mut server, target, 1, 7, false),
            [location(caller, 1, 11, 15)]
        );
    }
}

#[test]
fn global_and_instance_methods_with_the_same_name_rename_separately() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "def emit; end\nclass Sink\n  def emit; end\n  def run\n    emit()\n    ::emit()\n  end\nend",
    );
    for (decl, call, col) in [(0, 5, 6), (2, 4, 4)] {
        assert_eq!(
            refs(&mut server, ENTRY, decl, 7, false),
            [location(ENTRY, call, col, col + 4)]
        );
        let reply = rename(&mut server, ENTRY, decl, 7, Some("write"));
        let edits = &reply["result"]["documentChanges"][0]["edits"];
        assert_eq!(edits.as_array().map(Vec::len), Some(2), "{reply}");
        assert_eq!(
            edits[0]["range"],
            location(ENTRY, call, col, col + 4)["range"]
        );
    }
}

#[test]
fn closed_token_candidates_match_the_open_tree_including_paths_and_shorthand() {
    let model = "module A\n class Thing\n  def send?; true; end\n end\nend\ndef visit(& : A::Thing ->); end";
    let usage = "require \"./model\"\r\nvisit(&.send?)\r\ndef demo(item : A::Thing)\r\n  \"💎 #{item.send?}\" # item.send?\r\n  ::A::Thing.new.send?\r\nend\r\n";
    let run = |closed: bool| {
        let mut server = Server::default();
        open(&mut server, MODEL, model);
        if closed {
            disk(&mut server, ENTRY, usage);
        } else {
            open(&mut server, ENTRY, usage);
        }
        [(0, 7), (1, 8), (2, 7)].map(|(line, col)| refs(&mut server, MODEL, line, col, false))
    };
    let result = run(true);
    assert_eq!(result, run(false));
    assert_eq!(
        result[2],
        [
            location(ENTRY, 1, 8, 13),
            location(ENTRY, 3, 13, 18),
            location(ENTRY, 4, 17, 22)
        ]
    );
    for hits in &result[..2] {
        assert_eq!(hits.iter().filter(|h| h["uri"] == ENTRY).count(), 2);
    }
}

#[test]
fn large_program_search_uses_visible_owners_in_require_order_and_live_overlays() {
    let mut server = Server::default();
    let mut requires = String::from("require \"./model\"\n");
    for i in 0..40 {
        let name = format!("part{i}");
        disk(
            &mut server,
            &format!("file:///app/{name}.cr"),
            &format!("class Filler{i}; end\n"),
        );
        requires.push_str(&format!("require \"./{name}\"\n"));
    }
    let unrelated = "file:///app/unrelated.cr";
    disk(&mut server, unrelated, "class Post\n  def title; end\nend");
    let alias = "file:///app/alias.cr";
    disk(&mut server, alias, "alias Article = Other\n");
    requires.push_str("require \"./alias\"\nArticle.new.title\n");
    disk(&mut server, ENTRY, &requires);
    open(&mut server, MODEL, TYPES);
    let usage = location(ENTRY, 42, 12, 17);
    assert_eq!(
        refs(&mut server, MODEL, 6, 7, false),
        std::slice::from_ref(&usage)
    );
    assert!(refs(&mut server, MODEL, 1, 7, false).is_empty());
    open(&mut server, alias, "alias Article = Post\n");
    assert_eq!(refs(&mut server, MODEL, 1, 7, false), [usage]);
    assert!(refs(&mut server, MODEL, 6, 7, false).is_empty());
}

#[test]
fn closed_uses_can_depend_on_other_methods_and_keep_original_utf16_columns() {
    for (usage, count) in [
        (
            "def visit(item)\n  item.title\nend\ndef invoke\n  visit(Post.new)\nend",
            0,
        ),
        (
            "def visit(item : Post)\n  item.title\nend\ndef invoke\n  visit(Post.new)\nend",
            1,
        ),
        (
            "def build\n  pass(Post.new)\nend\ndef pass(arg)\n  arg\nend\ndef visit\n  build.title\nend",
            1,
        ),
        (
            "class View\n  private def other; \"💎\"; end; def use(item : Post); item.title; end\nend",
            1,
        ),
        (
            "def unused\n  2\nend\nclass View\n  def use(item : Post)\n    item.title\n  end\nend\n",
            1,
        ),
        (
            "def unused\n  2\nend\ndef use(item : Post)\n  item.title\n  broken(\nend\n",
            1,
        ),
    ] {
        // Large unrelated methods make this file eligible for range parsing.
        let others = (0..30)
            .map(|i| format!("def other{i}; {i}; end\n"))
            .collect::<String>();
        let text = format!("require \"./model\"\n{others}{usage}").replace('\n', "\r\n");
        let run = |closed: bool| {
            let mut server = Server::default();
            open(&mut server, MODEL, TYPES);
            if closed {
                disk(&mut server, ENTRY, &text);
            } else {
                open(&mut server, ENTRY, &text);
            }
            refs(&mut server, MODEL, 1, 7, false)
        };
        let expected = run(false);
        assert_eq!(expected.len(), count, "{usage}");
        assert_eq!(run(true), expected, "{usage}");
    }
}

#[test]
fn sibling_calls_keep_their_own_receiver_and_overload() {
    let mut server = Server::default();
    let source = r#"def emit(value); end
module Events
  def self.emit(value : Int32); end
  def self.emit(value : String); end
  def self.process
    emit(1)
    emit("two")
    ::emit(3)
    Other.emit(4)
    emit(5)
  end
end
module Other
  def self.emit(value); end
  def self.process
    emit(6)
    Events.emit(7)
  end
end
"#;
    open(&mut server, ENTRY, source);
    let numbers = vec![
        location(ENTRY, 5, 4, 8),
        location(ENTRY, 9, 4, 8),
        location(ENTRY, 16, 11, 15),
    ];
    for (line, col) in [(2, 12), (5, 5), (16, 12)] {
        assert_eq!(refs(&mut server, ENTRY, line, col, false), numbers);
    }
    assert_eq!(
        refs(&mut server, ENTRY, 3, 12, false),
        [location(ENTRY, 6, 4, 8)]
    );
    assert_eq!(
        refs(&mut server, ENTRY, 0, 5, false),
        [location(ENTRY, 7, 6, 10)]
    );
    assert_eq!(
        refs(&mut server, ENTRY, 13, 12, false),
        [location(ENTRY, 8, 10, 14), location(ENTRY, 15, 4, 8)]
    );
}

#[test]
fn indexed_class_calls_resolve_aliases_constants_and_lexical_names_in_the_current_graph() {
    let mut server = Server::default();
    let model = "class Base\n def self.build; end\n def take; end\nend\nclass Child < Base; end\nclass Other; def self.build; end; end\nalias Pick = Child\nITEM = Base.new";
    open(&mut server, MODEL, model);
    let caller = r#"require "./model"
Pick.build
Child.build
ITEM.take
module Local
  alias Pick = Other
  Pick.build
  ::Pick.build
end
Other.build
"#;
    disk(&mut server, ENTRY, caller);
    let expected = [
        location(ENTRY, 1, 5, 10),
        location(ENTRY, 2, 6, 11),
        location(ENTRY, 7, 9, 14),
    ];
    assert_eq!(refs(&mut server, MODEL, 1, 12, false), expected);
    assert_eq!(
        refs(&mut server, MODEL, 2, 6, false),
        [location(ENTRY, 3, 5, 9)]
    );
    server.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":MODEL,"version":8},
        "contentChanges":[{"text":model.replace("Pick = Child", "Pick = Other")}]
    }}));
    assert_eq!(
        refs(&mut server, MODEL, 1, 12, false),
        [expected[1].clone()]
    );
    open(&mut server, ENTRY, caller);
    assert_eq!(
        refs(&mut server, MODEL, 1, 12, false),
        [expected[1].clone()]
    );
}

#[test]
fn indexed_generic_receivers_include_matching_initializers_and_exclude_other_classes() {
    let mut server = Server::default();
    let model = "class Box(T)\n def initialize(n : Int32); end\n def initialize(n : String); end\nend\nclass Other; end";
    open(&mut server, MODEL, model);
    let caller = "require \"./model\"\nBox(String).new(1)\nOther.new\nBox(String).new(\"s\")\nBox(Int32).new(1)\n";
    disk(&mut server, ENTRY, caller);
    let expected = [location(ENTRY, 1, 12, 15), location(ENTRY, 4, 11, 14)];
    open(
        &mut server,
        "file:///app/query.cr",
        "require \"./model\"\nBox(Int32).new(1)",
    );
    let query = "file:///app/query.cr";
    let hits = refs(&mut server, query, 1, 12, false);
    assert_eq!(hits.len(), 3);
    for location in expected {
        assert!(hits.contains(&location), "{hits:?}");
    }
    open(&mut server, ENTRY, caller);
    assert_eq!(refs(&mut server, query, 1, 12, false), hits);
}

#[test]
fn large_searches_preserve_file_order_and_overlay_visibility_across_changes() {
    let mut server = Server::default();
    let lib = "module Catalog\n  def self.fetch; end\nend\n";
    open(&mut server, MODEL, lib);
    let caller = "require \"./model\"\nCatalog.fetch\nCatalog.fetch\n";
    let mut expected = Vec::new();
    for index in (0..80).rev() {
        let uri = format!("file:///app/caller{index:02}.cr");
        disk(&mut server, &uri, caller);
    }
    let overlay = "file:///app/caller43.cr";
    open(
        &mut server,
        overlay,
        "require \"./model\"\n# changed\n\nCatalog.fetch\n",
    );
    for index in 0..80 {
        let uri = format!("file:///app/caller{index:02}.cr");
        if uri == overlay {
            expected.push(location(&uri, 3, 8, 13));
        } else {
            expected.push(location(&uri, 1, 8, 13));
            expected.push(location(&uri, 2, 8, 13));
        }
    }
    assert_eq!(refs(&mut server, MODEL, 1, 13, false), expected);
    let mut with_decl = expected.clone();
    with_decl.push(location(MODEL, 1, 11, 16));
    assert_eq!(refs(&mut server, MODEL, 1, 13, true), with_decl);
    server.request(
        json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":overlay}}}),
    );
    let restored = refs(&mut server, MODEL, 1, 13, false);
    assert_eq!(restored.len(), 160);
    assert_eq!(restored[86], location(overlay, 1, 8, 13));
    assert_eq!(restored[87], location(overlay, 2, 8, 13));
}

#[test]
fn macro_for_bindings_shadow_outer_names_only_inside_their_bodies() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        r#"class User
  def name; end
  macro expose(*names)
    {% for name, i in names %}
      {{ name.id }}
      {% for name in name.args %}
        {{ name }}
      {% end %}
      {{ name }} {{ i }}
    {% end %}
  end
end
User.new.name"#,
    );
    assert_eq!(
        refs(&mut server, ENTRY, 4, 10, true),
        [
            location(ENTRY, 4, 9, 13),
            location(ENTRY, 5, 21, 25),
            location(ENTRY, 8, 9, 13),
            location(ENTRY, 3, 11, 15),
        ]
    );
    assert_eq!(
        refs(&mut server, ENTRY, 6, 12, true),
        [location(ENTRY, 6, 11, 15), location(ENTRY, 5, 13, 17)]
    );
    assert_eq!(
        refs(&mut server, ENTRY, 3, 17, true),
        [location(ENTRY, 8, 20, 21), location(ENTRY, 3, 17, 18)]
    );
    let change = rename(&mut server, ENTRY, 1, 7, Some("title"));
    let edits = &change["result"]["documentChanges"][0]["edits"];
    assert_eq!(
        edits.as_array().unwrap_or_else(|| panic!("{change}")).len(),
        2,
        "{change}"
    );
}

const MACROS: &str = "file:///sdk/compiler/crystal/macros.cr";
const CATALOG: &str = r#"module Crystal::Macros
  def flag?(name) : BoolLiteral; end
  abstract class ASTNode
    def id : MacroId; end
    def __crystal_pseudo_is_a?(type) : BoolLiteral; end
  end
  class TypeNode < ASTNode; end
  class MacroId < ASTNode; end
  class StringLiteral < ASTNode
    def id : MacroId; end
  end
end"#;

fn macro_server() -> Server {
    let mut s = Server::default();
    s.index_stdlib(MACROS, Some(CATALOG), Some("file:///sdk"));
    s
}

#[test]
fn sdk_macro_references_are_distinct_from_runtime_and_overridden_methods() {
    let mut s = macro_server();
    let code = r#"class Post
  def self.id; end
end
Post.id
macro show(arg)
  {{ arg.id }}
  {{ "text".id }}
  {{ Post.id }}
  arg.id
end"#;
    open(&mut s, ENTRY, code);
    disk(&mut s, MODEL, "macro other(arg)\n  {{ arg.id.id }}\nend");
    let mut uses = vec![
        location(ENTRY, 5, 9, 11),
        location(ENTRY, 7, 10, 12),
        location(MODEL, 1, 9, 11),
        location(MODEL, 1, 12, 14),
    ];
    assert_eq!(refs(&mut s, ENTRY, 5, 10, false), uses);
    assert_eq!(refs(&mut s, ENTRY, 3, 6, false), [location(ENTRY, 3, 5, 7)]);
    assert_eq!(
        refs(&mut s, ENTRY, 6, 13, false),
        [location(ENTRY, 6, 12, 14)]
    );
    open(&mut s, MACROS, CATALOG);
    uses.push(location(MACROS, 3, 8, 10));
    assert_eq!(refs(&mut s, MACROS, 3, 9, true), uses);
    for (uri, line, col) in [(ENTRY, 5, 10), (MACROS, 3, 9)] {
        for new in [None, Some("identifier")] {
            let reply = rename(&mut s, uri, line, col, new);
            assert_eq!(reply["error"]["code"], -32803, "{reply}");
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("standard library"),
                "{reply}"
            );
        }
    }
    s.index_stdlib(MACROS, None, None);
    assert!(refs(&mut s, ENTRY, 5, 10, true).is_empty());
}

#[test]
fn sdk_macro_references_follow_pseudo_names_and_active_guard_headers() {
    let mut s = macro_server();
    let source = "macro show(x)\n  {{ x.is_a?(TypeNode) }}\nend\n{% if flag?(:absent) %}\n  {% if flag?(:nested) %} x {% end %}\n{% end %}";
    open(&mut s, ENTRY, source);
    disk(&mut s, MODEL, "{% if flag?(:absent) %} y {% end %}");
    open(&mut s, MACROS, CATALOG);
    assert_eq!(
        refs(&mut s, MACROS, 4, 11, false),
        [location(ENTRY, 1, 7, 12)]
    );
    assert_eq!(
        refs(&mut s, ENTRY, 3, 8, true),
        [
            location(ENTRY, 3, 6, 11),
            location(MODEL, 0, 6, 11),
            location(MACROS, 1, 6, 11)
        ]
    );
    assert!(refs(&mut s, ENTRY, 4, 10, true).is_empty());
}

#[test]
fn sdk_references_start_at_shared_template_methods_and_ignore_runtime_class_calls() {
    let mut s = Server::default();
    let catalog = r#"macro string_methods(kind)
  def loud : {{kind}}; end
end
module Crystal::Macros
  class TypeNode
    string_methods TypeNode
  end
  class MacroId
    string_methods MacroId
  end
end"#;
    s.index_stdlib(MACROS, Some(catalog), None);
    let library = "class Record\n  def self.loud; end\nend\nRecord.loud\nmacro show\n  {{ Record.loud }}\nend";
    disk(&mut s, MODEL, library);
    open(&mut s, MACROS, catalog);
    let uses = [location(MODEL, 5, 12, 16), location(MACROS, 1, 6, 10)];
    assert_eq!(refs(&mut s, MACROS, 1, 8, true), uses);
    open(&mut s, MODEL, library);
    assert_eq!(refs(&mut s, MODEL, 5, 14, true), uses);
    assert_eq!(
        refs(&mut s, MODEL, 3, 8, false),
        [location(MODEL, 3, 7, 11)]
    );
    assert_eq!(rename(&mut s, MACROS, 1, 8, None)["error"]["code"], -32803);
}

#[test]
fn qualified_declarations_have_one_leaf_range_in_references_and_rename() {
    let model = "module M💎; end\nclass M💎::Café; end\nmodule Books; end\nclass Books::Café; end";
    let caller = "require \"./model\"\n::M💎::Café.new\nBooks::Café.new";
    let hits = [location(ENTRY, 1, 7, 11), location(MODEL, 1, 11, 15)];
    for (uri, col) in [(ENTRY, 8), (MODEL, 12)] {
        let mut s = Server::default();
        for (path, text) in [(MODEL, model), (ENTRY, caller)] {
            if path == uri {
                open(&mut s, path, text);
            } else {
                disk(&mut s, path, text);
            }
        }
        assert_eq!(refs(&mut s, uri, 1, col, false), hits[..1]);
        assert_eq!(refs(&mut s, uri, 1, col, true), hits);
        let prep = rename(&mut s, uri, 1, col, None);
        assert_eq!(prep["result"]["placeholder"], "Café", "{prep}");
        let reply = rename(&mut s, uri, 1, col, Some("Shop"));
        let changes = reply["result"]["documentChanges"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"));
        assert_eq!(changes.len(), 2);
        for (change, leaf) in changes.iter().zip(&hits) {
            assert_eq!(change["textDocument"]["uri"], leaf["uri"]);
            assert_eq!(
                change["edits"],
                json!([{"range":leaf["range"], "newText":"Shop"}])
            );
        }
    }
}

#[test]
fn word_index_follows_guarded_disk_changes_and_open_buffers_without_disk_hits() {
    let mut s = Server::default();
    open(&mut s, MODEL, "class Post\n  def prêt?; true; end\nend");
    let guarded =
        "require \"./model\"\n{% unless flag?(:skip_post) %}\nPost.new.prêt?\n{% end %}\n";
    let ordinary = "require \"./model\"\nPost.new.prêt?\n";
    let absent = "require \"./model\"\nPost.new\n";
    disk(&mut s, ENTRY, absent);
    assert!(refs(&mut s, MODEL, 1, 8, false).is_empty());
    open(&mut s, ENTRY, ordinary);
    assert_eq!(
        refs(&mut s, MODEL, 1, 8, false),
        [location(ENTRY, 1, 9, 14)]
    );
    disk(&mut s, ENTRY, guarded);
    assert_eq!(
        refs(&mut s, MODEL, 1, 8, false),
        [location(ENTRY, 1, 9, 14)]
    );
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":ENTRY}}}));
    assert_eq!(
        refs(&mut s, MODEL, 1, 8, false),
        [location(ENTRY, 2, 9, 14)]
    );
    disk(&mut s, ENTRY, absent);
    assert!(refs(&mut s, MODEL, 1, 8, false).is_empty());
    disk(&mut s, ENTRY, ordinary);
    assert_eq!(
        refs(&mut s, MODEL, 1, 8, false),
        [location(ENTRY, 1, 9, 14)]
    );
    s.index_source(ENTRY, None, None);
    assert!(refs(&mut s, MODEL, 1, 8, false).is_empty());
}

#[test]
fn references_dispatch_union_receivers_independently_before_comparing_overloads() {
    let mut server = workspace();
    open(
        &mut server,
        MODEL,
        r#"class First
  def write(value); end
end
class Second
  def write(text : String); end
  def write(num : Int32); end
end"#,
    );
    disk(
        &mut server,
        ENTRY,
        r#"require "./model"
def emit(outlet : First | Second)
  outlet.write("test")
end"#,
    );
    for line in [1, 4] {
        assert_eq!(
            refs(&mut server, MODEL, line, 7, false),
            [location(ENTRY, 2, 9, 14)]
        );
    }
    assert!(refs(&mut server, MODEL, 5, 7, false).is_empty());
}

#[test]
fn closed_reference_candidates_follow_flag_and_version_switches_and_overlays() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{
        "uri":"file:///app","microlite":{"entrypoints":[
            {"name":"default","path":"main.cr","crystalVersion":"1.22.3"},
            {"name":"preview","path":"main.cr","crystalVersion":"1.23.0","flags":["preview"]}
        ]}
    }]}}));
    let model = "class Post\n  def title; end\n  def heading; end\nend";
    open(&mut s, MODEL, model);
    let source = r#"require "./model"
{% if flag?(:preview) %}
  {% if compare_versions(Crystal::VERSION, "1.23.0") >= 0 %}
    Post.new.heading
  {% end %}
{% else %}
  "💎"; Post.new.title
{% end %}"#
        .replace('\n', "\r\n");
    disk(&mut s, ENTRY, &source);
    let switch = |s: &mut Server, name| {
        let response = s
            .request(json!({"id": 2,"method":"microlite/selectEntrypoint",
            "params":{"rootUri":"file:///app","name":name}}))
            .unwrap();
        assert_eq!(response["result"], true, "{response}");
    };
    let title = location(ENTRY, 6, 17, 22);
    let heading = location(ENTRY, 3, 13, 20);
    assert_eq!(
        refs(&mut s, MODEL, 1, 7, false),
        std::slice::from_ref(&title)
    );
    assert!(refs(&mut s, MODEL, 2, 7, false).is_empty());
    switch(&mut s, "preview");
    assert!(refs(&mut s, MODEL, 1, 7, false).is_empty());
    assert_eq!(
        refs(&mut s, MODEL, 2, 7, false),
        std::slice::from_ref(&heading)
    );
    open(
        &mut s,
        ENTRY,
        &source.replace("Post.new.heading", "Post.new.title"),
    );
    assert!(refs(&mut s, MODEL, 2, 7, false).is_empty());
    assert_eq!(
        refs(&mut s, MODEL, 1, 7, false),
        [location(ENTRY, 3, 13, 18)]
    );
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":ENTRY}}}));
    assert_eq!(refs(&mut s, MODEL, 2, 7, false), [heading]);
    switch(&mut s, "default");
    assert_eq!(refs(&mut s, MODEL, 1, 7, false), [title]);
    assert!(refs(&mut s, MODEL, 2, 7, false).is_empty());
}

#[test]
fn custom_generated_views_offer_navigation_but_do_not_authorize_edits() {
    let mut s = workspace();
    let entry = CALLER.replace(
        "ECR.render(\"row.html.ecr\")",
        "{{ read_file(\"out.cr\").id }}",
    );
    disk(&mut s, ENTRY, &entry);
    disk(
        &mut s,
        "file:///app/out.cr",
        r#"#<loc:push>(#<loc:"row.html.ecr",1,4> stale.value )#<loc:pop>.to_s io"#,
    );
    open(&mut s, ENTRY, &entry);
    assert!(refs(&mut s, ENTRY, 2, 6, false).contains(&location(VIEW, 0, 29, 34)));
    for (line, col, new) in [(2, 6, "caption"), (1, 10, "post")] {
        let response = rename(&mut s, ENTRY, line, col, Some(new));
        assert_eq!(
            response["error"]["message"], "Rename requires one unambiguous workspace declaration",
            "{response}"
        );
        assert!(response.get("result").is_none(), "{response}");
    }
}

fn highlights(
    server: &mut Server,
    uri: &str,
    line: usize,
    col: usize,
) -> Vec<(usize, usize, usize, usize)> {
    let reply = server
        .request(
            json!({"id":1,"method":"textDocument/documentHighlight","params":{
                "textDocument":{"uri":uri},"position":{"line":line,"character":col}
            }}),
        )
        .unwrap();
    reply["result"]
        .as_array()
        .unwrap_or_else(|| panic!("{reply}"))
        .iter()
        .map(|h| {
            let start = &h["range"]["start"];
            let end = &h["range"]["end"];
            assert_eq!(start["line"], end["line"]);
            (
                start["line"].as_u64().unwrap() as usize,
                start["character"].as_u64().unwrap() as usize,
                end["character"].as_u64().unwrap() as usize,
                h["kind"].as_u64().unwrap() as usize,
            )
        })
        .collect()
}

#[test]
fn highlights_bindings_and_reassignments_but_skip_comments_strings_and_shadowed_locals() {
    let mut server = Server::default();
    let capabilities = server
        .request(json!({"id":1,"method":"initialize","params":{}}))
        .unwrap();
    assert_eq!(
        capabilities["result"]["capabilities"]["documentHighlightProvider"],
        true
    );
    open(
        &mut server,
        ENTRY,
        "def f(item : String)\r\n  item = item.strip\r\n  \"🌍\"; item # item\r\n  \"item\"\r\n  all.each do |item|\r\n    item\r\n  end\r\n  item\r\nend\r\ndef g(item); item; end",
    );
    let hits = vec![
        (0, 6, 10, 3),
        (1, 2, 6, 3),
        (1, 9, 13, 2),
        (2, 8, 12, 2),
        (7, 2, 6, 2),
    ];
    for (line, col) in [(0, 7), (1, 4), (7, 6)] {
        assert_eq!(highlights(&mut server, ENTRY, line, col), hits);
    }
    assert_eq!(
        highlights(&mut server, ENTRY, 5, 5),
        [(4, 15, 19, 3), (5, 4, 8, 2)]
    );
    for (line, col) in [(2, 16), (3, 4)] {
        assert!(highlights(&mut server, ENTRY, line, col).is_empty());
    }
}

#[test]
fn highlights_only_matching_overloads_and_receivers_in_the_current_file() {
    let mut server = workspace();
    open(&mut server, MODEL, TYPES);
    open(&mut server, ENTRY, CALLER);
    assert_eq!(highlights(&mut server, ENTRY, 2, 6), [(2, 4, 9, 2)]);
    assert_eq!(highlights(&mut server, MODEL, 1, 7), [(1, 6, 11, 3)]);
    server.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":ENTRY,"version":8},
    "contentChanges":[{"text":"def use(x : String); end\ndef use(x : Int32); end\nuse(1)\nuse(\"ok\")\nuse(2)\nmissing\nmissing"}]}}));
    assert_eq!(
        highlights(&mut server, ENTRY, 3, 0),
        [(0, 4, 7, 3), (3, 0, 3, 2)]
    );
    assert_eq!(
        highlights(&mut server, ENTRY, 1, 5),
        [(1, 4, 7, 3), (2, 0, 3, 2), (4, 0, 3, 2)]
    );
    assert!(highlights(&mut server, ENTRY, 5, 3).is_empty());
}

#[test]
fn highlights_in_templates_share_captures_but_exclude_markup_and_escaped_tags() {
    let mut server = workspace();
    open(
        &mut server,
        VIEW,
        "p <%= p.title %>\n<%# p %><%% p %>\n<%= p.title %>",
    );
    assert_eq!(
        highlights(&mut server, VIEW, 0, 6),
        [(0, 6, 7, 2), (2, 4, 5, 2)]
    );
    assert!(highlights(&mut server, VIEW, 0, 0).is_empty());
    assert!(highlights(&mut server, VIEW, 1, 4).is_empty());
}

#[test]
fn compiler_traced_structural_calls_and_generated_readers_never_authorize_partial_renames() {
    let model = include_str!("fixtures/references/src/model.cr");
    let main = include_str!("fixtures/references/src/main.cr");
    // All eleven physical calls to play, label and title in the compiler
    // trace. Two unrelated getters have the same spelling and virtual line.
    let groups = [
        (
            3,
            6,
            vec![location(ENTRY, 3, 6, 10), location(ENTRY, 9, 6, 10)],
        ),
        (
            7,
            6,
            vec![location(ENTRY, 5, 6, 11), location(ENTRY, 11, 6, 11)],
        ),
        (
            1,
            9,
            vec![
                location(ENTRY, 4, 6, 11),
                location(ENTRY, 10, 6, 11),
                location(MODEL, 4, 4, 9),
                location(MODEL, 8, 4, 9),
            ],
        ),
        (
            13,
            9,
            vec![location(ENTRY, 13, 10, 15), location(MODEL, 16, 4, 9)],
        ),
        (15, 6, vec![location(ENTRY, 14, 10, 14)]),
    ];
    let mut server = Server::default();
    disk(&mut server, MODEL, model);
    disk(&mut server, ENTRY, main);
    open(&mut server, MODEL, model);
    for (line, column, calls) in &groups {
        assert_eq!(&refs(&mut server, MODEL, *line, *column, false), calls);
        // Even a rename from a concrete declaration could miss an
        // unrestricted receiver in a closed file.
        let reply = rename(&mut server, MODEL, *line, *column, Some("converted"));
        assert_eq!(reply["error"]["code"], -32803, "{reply}");
    }
    server
        .request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":MODEL}}}));
    open(&mut server, ENTRY, main);
    for (_, _, calls) in &groups {
        for hit in calls.iter().filter(|hit| hit["uri"] == ENTRY) {
            let at = &hit["range"]["start"];
            let line = at["line"].as_u64().unwrap() as usize;
            let col = at["character"].as_u64().unwrap() as usize;
            assert_eq!(&refs(&mut server, ENTRY, line, col, false), calls);
            let reply = rename(&mut server, ENTRY, line, col, Some("converted"));
            assert_eq!(reply["error"]["code"], -32803, "{reply}");
        }
    }

    // With an explicit receiver restriction, both calls and only the
    // intended physical definition can change. A getter is still generated.
    let typed = main.replace("render(row)", "render(row : Track)");
    server.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":ENTRY,"version":8},"contentChanges":[{"text":typed}]
    }}));
    let reply = rename(&mut server, ENTRY, 3, 6, Some("start"));
    let edit = |uri, line| json!({"range":location(uri,line,6,10)["range"],"newText":"start"});
    assert_eq!(
        reply["result"]["documentChanges"],
        json!([
            {"textDocument":{"uri":ENTRY,"version":8},"edits":[edit(ENTRY,3),edit(ENTRY,9)]},
            {"textDocument":{"uri":MODEL,"version":null},"edits":[edit(MODEL,3)]}
        ])
    );
    for new in [None, Some("converted")] {
        let reply = rename(&mut server, ENTRY, 4, 6, new);
        assert_eq!(reply["error"]["code"], -32803, "{reply}");
    }
}

#[test]
fn case_assignment_routes_same_named_getters_to_their_own_arms() {
    let model = r#"class Post
  getter title : String = "post"
end
class Other
  getter title : String = "other"
end"#;
    let main = r#"require "./model"
def show(item)
  case row = item.content
  when Post
    row.title
  when Other
    row.title
  end
end
Post.new.title
Other.new.title
"#;
    let mut server = Server::default();
    disk(&mut server, MODEL, model);
    disk(&mut server, ENTRY, main);
    open(&mut server, MODEL, model);
    for (decl, arm, line, col) in [(1, 4, 9, 9), (4, 6, 10, 10)] {
        let calls = [
            location(ENTRY, arm, 8, 13),
            location(ENTRY, line, col, col + 5),
        ];
        assert_eq!(refs(&mut server, MODEL, decl, 10, false), calls);
    }
    open(&mut server, ENTRY, main);
    for (arm, line, col) in [(4, 9, 9), (6, 10, 10)] {
        let calls = [
            location(ENTRY, arm, 8, 13),
            location(ENTRY, line, col, col + 5),
        ];
        assert_eq!(refs(&mut server, ENTRY, arm, 9, false), calls);
        assert_eq!(
            rename(&mut server, ENTRY, arm, 9, Some("header"))["error"]["code"],
            -32803
        );
    }
    assert_eq!(
        refs(&mut server, ENTRY, 2, 8, false),
        [location(ENTRY, 4, 4, 7), location(ENTRY, 6, 4, 7)]
    );
    let plan = rename(&mut server, ENTRY, 2, 8, Some("record"));
    let edits = &plan["result"]["documentChanges"][0]["edits"];
    assert_eq!(edits.as_array().unwrap().len(), 3, "{plan}");
}

#[test]
fn open_union_references_follow_navigation_without_weakening_rename() {
    let model = "class Post\n  def save; end\nend\nclass Note\n  def save; end\nend";
    let main = r#"require "./model"
def run(flag)
  one = flag ? Post.new : (other ? nil : unknown)
  one.save
  many = flag ? Post.new : (other ? nil : (third ? Note.new : unknown))
  many.save
  closed = flag ? Post.new : nil
  closed.save
end
"#;
    let mut server = Server::default();
    disk(&mut server, MODEL, model);
    disk(&mut server, ENTRY, main);
    open(&mut server, MODEL, model);
    assert_eq!(
        refs(&mut server, MODEL, 1, 7, false),
        [location(ENTRY, 3, 6, 10)]
    );
    assert!(refs(&mut server, MODEL, 4, 7, false).is_empty());
    assert_eq!(
        rename(&mut server, MODEL, 1, 7, Some("persist"))["error"]["code"],
        -32803
    );
    open(&mut server, ENTRY, main);
    assert_eq!(
        refs(&mut server, ENTRY, 3, 7, false),
        [location(ENTRY, 3, 6, 10)]
    );
    assert_eq!(
        rename(&mut server, ENTRY, 3, 7, Some("persist"))["error"]["code"],
        -32803
    );
}

#[test]
fn adjacent_calls_can_dispatch_to_a_macro_or_instance_method_by_arity() {
    let src = r#"class Build
  macro emit(first)
    {{first}}
  end
  def emit(first, second); end
  def process
    emit(1)
    emit(1, 2)
    emit(3)
  end
end"#;
    let mut server = Server::default();
    open(&mut server, ENTRY, src);
    for (line, column) in [(1, 8), (6, 5), (8, 5)] {
        assert_eq!(
            refs(&mut server, ENTRY, line, column, false),
            [location(ENTRY, 6, 4, 8), location(ENTRY, 8, 4, 8)]
        );
    }
    for (line, column) in [(4, 7), (7, 5)] {
        assert_eq!(
            refs(&mut server, ENTRY, line, column, false),
            [location(ENTRY, 7, 4, 8)]
        );
    }
}

#[test]
fn nested_key_read_can_reuse_a_parameter_bound_after_recursive_lookup() {
    let lib = r#"class Item
  property title : String
end
class Other
  property title : String
end
class Table
  def fetch(key : String) : Group; end
end
class Group
  def add(value : Item); end
end"#;
    let main = r#"require "./model"
def run(item, table : Table)
  item.title
  group = table.fetch(item.title)
  group.add(item)
end"#;
    // Inferring the input from add(item) also visits the key expression
    // while the input is pending. Its independent lookup must still work.
    let calls = [location(ENTRY, 2, 7, 12), location(ENTRY, 3, 27, 32)];
    for (uri, line, column) in [(MODEL, 1, 12), (ENTRY, 2, 8), (ENTRY, 3, 28)] {
        let mut server = Server::default();
        disk(&mut server, MODEL, lib);
        disk(&mut server, ENTRY, main);
        open(&mut server, uri, if uri == MODEL { lib } else { main });
        assert_eq!(refs(&mut server, uri, line, column, false), calls);
    }
    let mut server = Server::default();
    disk(&mut server, MODEL, &lib.replace("value : Item", "value"));
    open(&mut server, ENTRY, main);
    for (line, column) in [(2, 8), (3, 28)] {
        assert!(refs(&mut server, ENTRY, line, column, false).is_empty());
    }
}

// Bound work by cancellation polls instead of a machine-dependent timeout.
fn bounded_rename(server: &mut Server, line: usize, character: usize, new_name: &str) -> Value {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let query = json!({"id":3,"method":"textDocument/rename","params":{
        "textDocument":{"uri":ENTRY},"position":{"line":line,"character":character},"newName":new_name
    }});
    let checks = AtomicUsize::new(0);
    server
        .request_cancellable(query, move || checks.fetch_add(1, Ordering::Relaxed) >= 256)
        .unwrap()
}

#[test]
fn local_rename_stays_in_the_binding_method_even_with_many_template_namesakes() {
    let mut server = workspace();
    let mut text = String::from(
        "def process(context : Post)\n  [1].each { context.title }\n  [1].each { |context| context }\n  context = context\n  occupied = 0\nend\n",
    );
    for i in 0..64 {
        text.push_str(&format!(
            "def render_{i}(context)\n  value = context\n  ECR.render(\"view_{i}.ecr\")\nend\n"
        ));
        disk(
            &mut server,
            &format!("file:///app/view_{i}.ecr"),
            "<%= context %>",
        );
    }
    text.push_str("process(context: Post.new)\n");
    open(&mut server, ENTRY, &text);
    let reply = bounded_rename(&mut server, 1, 15, "value");
    let edits = [
        (1, 13, "value"),
        (3, 2, "value"),
        (3, 12, "value"),
        (0, 12, "context value"),
    ]
    .map(
        |(line, col, new)| json!({"range":location(ENTRY,line,col,col+7)["range"], "newText":new}),
    );
    assert_eq!(
        reply["result"]["documentChanges"],
        json!([{
            "textDocument":{"uri":ENTRY,"version":7},"edits":edits
        }]),
        "{reply}"
    );
    assert_eq!(refs(&mut server, ENTRY, 0, 14, false).len(), 3);
    assert_eq!(
        rename(&mut server, ENTRY, 0, 14, Some("occupied"))["error"]["code"],
        -32803
    );
}

#[test]
fn local_rename_keeps_nested_captures_and_checks_live_wrapper_bodies() {
    const CHILD: &str = "file:///app/item.ecr";
    let mut server = workspace();
    disk(
        &mut server,
        VIEW,
        "<%= context %> <%= ECR.render(\"item.ecr\") %>",
    );
    disk(&mut server, CHILD, "context <%# context %> <%= context %>");
    disk(&mut server, MODEL, "macro draw; 1; end");
    let text = "require \"./model\"\ndef page(context)\n  draw\nend\n";
    open(&mut server, ENTRY, text);
    assert_eq!(
        rename(&mut server, ENTRY, 1, 10, Some("row"))["result"]["documentChanges"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    open(
        &mut server,
        MODEL,
        "macro draw\n  ECR.render(\"row.html.ecr\")\nend",
    );
    let result = rename(&mut server, ENTRY, 1, 10, Some("row"));
    let changes = result["result"]["documentChanges"]
        .as_array()
        .unwrap_or_else(|| panic!("{result}"));
    assert_eq!(changes.len(), 3, "{result}");
    for (uri, line, col) in [(ENTRY, 1, 9), (VIEW, 0, 4), (CHILD, 0, 27)] {
        let change = changes
            .iter()
            .find(|c| c["textDocument"]["uri"] == uri)
            .unwrap();
        let new = if uri == ENTRY { "context row" } else { "row" };
        assert_eq!(
            change["edits"],
            json!([{"range":location(uri,line,col,col+7)["range"],"newText":new}]),
            "{uri}"
        );
    }
    assert_eq!(refs(&mut server, ENTRY, 1, 10, false).len(), 2);
    open(&mut server, CHILD, "<% row = 1 %> <%= context %>");
    assert_eq!(
        rename(&mut server, ENTRY, 1, 10, Some("row"))["error"]["code"],
        -32803
    );
    open(&mut server, CHILD, "<% context = 1 %> <%= context %>");
    assert_eq!(
        refs(&mut server, ENTRY, 1, 10, false),
        [location(VIEW, 0, 4, 11)]
    );
}

#[test]
fn local_rename_still_rejects_a_template_shared_with_another_method() {
    let mut server = workspace();
    disk(&mut server, VIEW, "<%= context %>");
    open(
        &mut server,
        ENTRY,
        "def show(context)\n  ECR.render(\"row.html.ecr\")\nend\ndef other(context)\n  ECR.render(\"row.html.ecr\")\nend",
    );
    // This template sorts first but has no connection to either method.
    // The directly named template should rule out the edit before we scan it.
    disk(
        &mut server,
        "file:///app/archive.ecr",
        &"<%= context %>".repeat(256),
    );
    let reply = bounded_rename(&mut server, 0, 10, "item");
    assert_eq!(reply["error"]["code"], -32803, "{reply}");
    assert_eq!(
        refs(&mut server, ENTRY, 0, 10, false),
        [location(VIEW, 0, 4, 11)]
    );
}

#[test]
fn local_conflicts_are_checked_separately_for_each_capture_and_edit() {
    let mut server = workspace();
    open(
        &mut server,
        ENTRY,
        "def show(value)\n  value = value\n  ECR.render(\"row.html.ecr\")\nend",
    );
    disk(
        &mut server,
        VIEW,
        "<%= value %> <%= value %> <% result = 1 %>",
    );
    for new in ["result", "item", "result"] {
        let reply = rename(&mut server, ENTRY, 1, 11, Some(new));
        if new == "result" {
            assert_eq!(reply["error"]["code"], -32803, "{reply}");
        } else {
            let changes = &reply["result"]["documentChanges"];
            assert_eq!(changes[0]["edits"].as_array().unwrap().len(), 3);
            assert_eq!(changes[1]["edits"].as_array().unwrap().len(), 2);
        }
    }
}

#[test]
fn cached_field_references_track_new_reads_in_a_reopening() {
    let mut server = Server::default();
    open(&mut server, MODEL, "class Item\n  @foo : Int32 = 1\nend\n");
    let source = "require \"./model\"\nclass Item\n  def test\n    1\n  end\nend\n";
    open(&mut server, ENTRY, source);
    let declaration = location(MODEL, 1, 2, 6);
    assert_eq!(
        refs(&mut server, MODEL, 1, 4, true),
        std::slice::from_ref(&declaration)
    );
    for (version, body) in [(8, "@foo; 1"), (9, "1")] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":ENTRY,"version":version},
            "contentChanges":[{"text":source.replace('1', body)}]
        }}));
        let hits = refs(&mut server, MODEL, 1, 4, true);
        assert!(hits.contains(&declaration));
        assert_eq!(
            hits.contains(&location(ENTRY, 3, 4, 8)),
            version == 8,
            "{hits:?}"
        );
    }
}

#[test]
fn a_destructured_splat_binds_the_name_without_the_star() {
    let mut server = workspace();
    open(
        &mut server,
        ENTRY,
        "first, *rest = {1, true, :ok}\np rest\n",
    );
    for (line, col) in [(0, 9), (1, 3)] {
        let hits = refs(&mut server, ENTRY, line, col, true);
        assert_eq!(hits.len(), 2);
        assert!(hits.contains(&location(ENTRY, 0, 8, 12)));
        assert!(hits.contains(&location(ENTRY, 1, 2, 6)));
        assert_eq!(
            refs(&mut server, ENTRY, line, col, false),
            [location(ENTRY, 1, 2, 6)]
        );
    }
}

#[test]
fn rescued_locals_keep_their_identity_within_the_protected_block() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "def run\n loop do\n  item = yield\n rescue\n  use(item)\n ensure\n  clean(item)\n end\n loop do\n  item = 2\n  use(item)\n end\nend",
    );
    let hits = refs(&mut server, ENTRY, 2, 3, true);
    assert_eq!(hits.len(), 3, "{hits:?}");
    assert_eq!(refs(&mut server, ENTRY, 4, 7, true), hits);
    let edit = rename(&mut server, ENTRY, 4, 7, Some("value"));
    assert_eq!(
        edit["result"]["documentChanges"][0]["edits"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_shared_caller_can_refer_to_each_binary_but_cannot_be_renamed_as_one() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}));
    let a = "file:///app/alpha.cr";
    let b = "file:///app/beta.cr";
    let caller = "class Item; end\nItem.new.cost";
    let source = "require \"./model\"\nclass Item\n  def cost; 1; end\nend";
    open(&mut s, MODEL, caller);
    open(&mut s, a, source);
    open(&mut s, b, source);
    for uri in [a, b] {
        assert_eq!(refs(&mut s, uri, 2, 7, false), [location(MODEL, 1, 9, 13)]);
        assert!(
            rename(&mut s, uri, 2, 7, Some("price"))
                .get("error")
                .is_some()
        );
    }
    assert!(rename(&mut s, MODEL, 1, 10, None).get("error").is_some());
}

#[test]
fn shared_rename_checks_all_consumers_and_deduplicates_edits() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}));
    let source = "require \"./model\"\nItem.new.cost";
    let other = "file:///app/worker.cr";
    open(
        &mut s,
        MODEL,
        "class Item; def cost; 1; end; end\nItem.new.cost",
    );
    disk(&mut s, ENTRY, source);
    disk(&mut s, other, source);
    assert_eq!(refs(&mut s, MODEL, 0, 17, false).len(), 3);
    let result = rename(&mut s, MODEL, 0, 17, Some("price"));
    let changes = result["result"]["documentChanges"]
        .as_array()
        .unwrap_or_else(|| panic!("{result}"));
    assert_eq!(changes.len(), 3);
    assert_eq!(
        changes
            .iter()
            .map(|c| c["edits"].as_array().unwrap().len())
            .sum::<usize>(),
        4
    );
    for extra in ["require \"./missing\"", "class Item; def price; end; end"] {
        disk(&mut s, other, &format!("{source}\n{extra}"));
        assert!(
            rename(&mut s, MODEL, 0, 17, Some("price"))
                .get("error")
                .is_some()
        );
    }
}

#[test]
fn abstract_call_navigation_does_not_merge_unrelated_override_references() {
    let mut server = Server::default();
    open(
        &mut server,
        ENTRY,
        "module Job\n  abstract def run\nend\nclass Work\n  include Job\n  def run; end\nend\ndef use(job : Job)\n  job.run\n  Work.new.run\nend",
    );
    let result = refs(&mut server, ENTRY, 8, 7, true);
    assert!(result.contains(&location(ENTRY, 1, 15, 18)), "{result:?}");
    assert!(!result.contains(&location(ENTRY, 9, 11, 14)), "{result:?}");
}
