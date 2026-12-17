use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/src/main.cr";
const DETACHED: &str = "file:///app/src/detached.cr";
const LIB: &str = "file:///app/src/lib.cr";
const MODEL: &str = "file:///app/src/model.cr";
const EXPOSE: &str = "macro expose(n)\n  def self.{{n.id}}; end\nend\n";
const ROW: &str = "class Row\n  expose :first\nend\n";

fn request(s: &mut Server, method: &str, params: Value) -> Value {
    let r = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(r.get("error").is_none(), "{method}: {r}");
    r["result"].clone()
}

fn setup() -> Server {
    let mut s = Server::default();
    request(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[{"path":"src/main.cr"}]}}]}),
    );
    let main = "require \"./lib\"\nrequire \"./model\"\nRow.first\nRow.second";
    let leaf = "require \"./model\"\nRow.first\nRow.second";
    for (uri, text) in [(MAIN, main), (LIB, EXPOSE), (MODEL, ROW), (DETACHED, leaf)] {
        request(
            &mut s,
            "microlite/stdlib",
            json!({"uri":uri,"text":text,"rootUri":"file:///app/src"}),
        );
        request(&mut s, "microlite/file", json!({"uri":uri,"text":text}));
        if uri != LIB {
            request(
                &mut s,
                "textDocument/didOpen",
                json!({"textDocument":{"uri":uri,"text":text,"version":1}}),
            );
        }
    }
    s
}

fn change(s: &mut Server, version: i32, text: &str) {
    request(
        s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":MODEL,"version":version},"contentChanges":[{"text":text}]}),
    );
}

fn jump(s: &mut Server, uri: &str, line: u32) -> Value {
    request(
        s,
        "textDocument/definition",
        json!({"textDocument":{"uri":uri},"position":{"line":line,"character":5}}),
    )
}

#[test]
fn detached_sdk_file_and_main_see_only_their_own_macro_providers() {
    let mut s = setup();
    for _ in 0..2 {
        assert_eq!(jump(&mut s, MAIN, 2)[0]["uri"], MODEL);
        assert_eq!(jump(&mut s, DETACHED, 1), json!([]));
    }
    // The entrypoint is inactive when a watcher replaces its macro provider.
    let changed = EXPOSE.replace("{{n.id}}", "second");
    request(&mut s, "microlite/file", json!({"uri":LIB,"text":changed}));
    assert_eq!(jump(&mut s, MAIN, 2), json!([]));
    assert_eq!(jump(&mut s, MAIN, 3)[0]["uri"], MODEL);
    assert_eq!(jump(&mut s, DETACHED, 2), json!([]));
}

#[test]
fn repairing_an_sdk_invocation_rebases_the_generated_member() {
    let mut s = setup();
    assert_eq!(jump(&mut s, MAIN, 2)[0]["range"]["start"]["line"], 1);
    change(&mut s, 2, &ROW.replace("first", "second"));
    assert_eq!(jump(&mut s, MAIN, 2), json!([]));
    assert_eq!(jump(&mut s, MAIN, 3)[0]["uri"], MODEL);
    change(&mut s, 3, &format!("\n{ROW}"));
    assert_eq!(jump(&mut s, MAIN, 2)[0]["range"]["start"]["line"], 2);
    assert_eq!(jump(&mut s, MAIN, 3), json!([]));
}

#[test]
fn edit_ignored_in_the_detached_file_still_invalidates_the_entrypoint() {
    let mut s = setup();
    assert_eq!(jump(&mut s, MAIN, 2)[0]["uri"], MODEL);
    assert_eq!(jump(&mut s, DETACHED, 1), json!([]));
    // Without lib.cr the active program has no macro named "expose".
    change(&mut s, 2, &ROW.replace("first", "second"));
    assert_eq!(jump(&mut s, DETACHED, 2), json!([]));
    assert_eq!(jump(&mut s, MAIN, 2), json!([]));
    assert_eq!(jump(&mut s, MAIN, 3)[0]["uri"], MODEL);
}
