use microlite::Server;
use serde_json::{Value, json};

fn search(s: &mut Server, query: &str) -> Vec<Value> {
    let reply = s
        .request(json!({"method":"workspace/symbol","id":2,"params":{"query":query}}))
        .unwrap();
    reply["result"].as_array().expect("symbol list").clone()
}

fn open(s: &mut Server, uri: &str, text: &str) {
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"version":1}}}));
}

fn file(s: &mut Server, uri: &str, text: &str) {
    s.request(json!({"method":"microlite/file","params":{"uri":uri,"text":text}}));
}

#[test]
fn handles_multiple_roots_overlays_updates_and_removed_files_without_an_active_document() {
    let mut s = Server::default();
    let a = "file:///a/model.cr";
    let b = "file:///b/other.cr";
    let caps=s.request(json!({"method":"initialize","id":1,"params":{"workspaceFolders":[{"uri":"file:///a"},{"uri":"file:///b"}]}})).unwrap();
    assert_eq!(
        caps["result"]["capabilities"]["workspaceSymbolProvider"],
        true
    );
    file(&mut s, a, "class Model; end");
    file(&mut s, b, "class Model; end");
    s.request(json!({"method":"microlite/stdlib","params":{"uri":"file:///sdk/model.cr","rootUri":"file:///sdk","text":"class Model; end"}}));
    assert_eq!(search(&mut s, "model").len(), 2);
    open(&mut s, b, "class Model; end");
    assert_eq!(search(&mut s, "model")[0]["location"]["uri"], b);
    s.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":b,"version":2},"contentChanges":[{"text":"class Draft; end"}]}}));
    file(&mut s, b, "class Saved; end");
    assert_eq!(search(&mut s, "model").len(), 1);
    assert_eq!(search(&mut s, "Dra")[0]["location"]["uri"], b);
    assert!(search(&mut s, "saved").is_empty());
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":b}}}));
    assert_eq!(search(&mut s, "saved").len(), 1);
    s.request(json!({"method":"microlite/file","params":{"uri":b,"text":null}}));
    assert!(search(&mut s, "saved").is_empty());
    assert!(search(&mut s, "draft").is_empty());
    assert_eq!(
        s.request(json!({"method":"workspace/symbol","id":1,"params":{"query":null}}))
            .unwrap()["error"]["code"],
        -32602
    );
}

#[test]
fn qualified_search_distinguishes_owners_class_methods_and_overloads() {
    let mut s = Server::default();
    let uri = "untitled:models.cr";
    open(
        &mut s,
        uri,
        "module API\n  class User\n    def self.fetch; end\n    def fetch(x : Int32); end\n    def fetch(x : String); end\n    def initialize; end\n  end\nend\nclass Other; def fetch; end; end\ndef helper; end",
    );
    let hits = search(&mut s, " ::api::user#ftch ");
    assert_eq!(hits.len(), 2);
    assert_eq!(
        hits[0],
        json!({"name":"fetch","containerName":"API::User","kind":6,"location":{"uri":uri,"range":{"start":{"line":3,"character":8},"end":{"line":3,"character":13}}}})
    );
    assert_eq!(hits[1]["location"]["range"]["start"]["line"], 4);
    assert_eq!(search(&mut s, "User.fetch").len(), 1);
    assert_eq!(search(&mut s, "API::User::fetch").len(), 3);
    assert_eq!(search(&mut s, "fetch").len(), 4);
    assert_eq!(search(&mut s, "helper")[0]["kind"], 12);
    assert_eq!(search(&mut s, "initialize")[0]["kind"], 9);
    assert_eq!(search(&mut s, "api::user")[0]["name"], "User");
}

#[test]
fn cap_does_not_drop_late_exact_hits_and_names_select_utf16_source_text() {
    let mut s = Server::default();
    file(
        &mut s,
        "file:///a.cr",
        &(0..640)
            .map(|i| format!("def result_{i}; end\n"))
            .collect::<String>(),
    );
    file(
        &mut s,
        "file:///z.cr",
        "\"🌍\"; def result; end\r\ndef café; end",
    );
    assert_eq!(search(&mut s, "").len(), 256);
    let results = search(&mut s, "result");
    assert_eq!(results.len(), 256);
    assert_eq!(results[0]["name"], "result");
    assert_eq!(results[0]["location"]["range"]["start"]["character"], 10);
    assert_eq!(search(&mut s, "CAFÉ")[0]["name"], "café");
    assert_eq!(results, search(&mut s, "RESULT"));
}
