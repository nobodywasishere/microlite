//! Calls can have zero arguments without parentheses. A block attached to
//! the outer expression never belongs to the bare call used as its receiver.
use serde_json::{Value, json};
use uvite::Server;

fn ask(source: &str, method: &str) -> Value {
    let (before, after) = source.split_once('¦').unwrap();
    let uri = "file:///overloads.cr";
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{before}{after}")
        }}}),
    );
    let position = json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()});
    let mut params = json!({"textDocument":{"uri":uri},"position":position});
    if method == "inlayHint" {
        params["range"] = json!({"start":{"line":0,"character":0},"end":position});
    }
    let mut reply = server
        .request(json!({"id":1,"method":format!("textDocument/{method}"),"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{source}\n{reply}");
    reply["result"].take()
}

fn definitions(source: &str) -> Vec<u64> {
    ask(source, "definition")
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["range"]["start"]["line"].as_u64().unwrap())
        .collect()
}

#[test]
fn bare_zero_argument_methods_use_their_own_arity_and_block() {
    let defs = "def read(n : Int32); end\ndef read(&); yield; end\ndef read; end\n";
    for (call, line) in [
        ("re¦ad", 2),
        ("re¦ad()", 2),
        ("re¦ad if ready?", 2),
        ("return re¦ad", 2),
        ("x = re¦ad", 2),
        ("foo(re¦ad)", 2),
        ("re¦ad.tap { work }", 2),
        ("re¦ad.tap do |x|\n x\nend", 2),
        ("re¦ad 1", 0),
        ("re¦ad { 42 }", 1),
        ("re¦ad do\n 42\nend", 1),
        ("re¦ad(&handler)", 1),
    ] {
        let source = format!("{defs}{call}");
        assert_eq!(definitions(&source), [line], "{call}");
    }
    assert_eq!(
        ask(&format!("{defs}re¦ad"), "hover")["contents"]["value"],
        "def read"
    );
}

#[test]
fn bare_selection_flows_into_receiver_types_but_never_reinterprets_declarations() {
    let defs = "class Box\n def key; end\nend\ndef lookup(k) : Int32; end\ndef lookup : Box; end\n";
    assert_eq!(definitions(&format!("{defs}lookup.ke¦y")), [1]);
    assert_eq!(
        ask(&format!("{defs}x = lookup\n¦x"), "hover")["contents"]["value"],
        "x : Box"
    );
    assert_eq!(
        definitions(&defs.replace("lookup(k)", "loo¦kup(k)")),
        [3, 4]
    );
    for partial in ["loo¦kup(", "loo¦kup {", "loo¦kup do"] {
        assert_eq!(
            definitions(&format!("{defs}{partial}")),
            [3, 4],
            "{partial}"
        );
    }
}
