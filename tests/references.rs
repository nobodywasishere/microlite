use serde_json::{Value, json};
use uvite::Server;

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
    server.request(json!({"method":"uvite/file","params":{"uri":uri,"text":text}}));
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
    server.request(json!({"method":"uvite/file","params":{"uri":ENTRY,"text":null}}));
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
    server.request(json!({"method":"uvite/stdlib","params":{"rootUri":"file:///sdk","uri":"file:///sdk/string.cr","text":"class String\n  def ready?\n  end\nend"}}));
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
