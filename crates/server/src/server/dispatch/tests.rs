use super::*;

const URI: &str = "file:///workspace/main.cr";

fn open() -> Server {
    let mut server = Server::default();
    let notification = json!({"method":"textDocument/didOpen", "params":{
        "textDocument":{"uri":URI,"version":2,"text":"foo = 42\n"}
    }});
    assert!(server.request(notification).is_none());
    assert_eq!(server.open[URI].doc.version, 2);
    server
}

#[test]
fn unknown_methods_keep_the_document_parameter_check_and_id() {
    let mut server = Server::default();
    for (method, params, code) in [
        ("mystery", json!({}), -32601),
        ("workspace/mystery", Value::Null, -32601),
        ("textDocument/mystery", Value::Null, -32602),
        (
            "textDocument/mystery",
            json!({"textDocument":{"uri":2}}),
            -32602,
        ),
        (
            "textDocument/mystery",
            json!({"textDocument":{"uri":URI}}),
            -32601,
        ),
        (
            "textDocument/foldingRange",
            json!({"textDocument":{"uri":URI}}),
            -32602,
        ),
    ] {
        let reply = server
            .request(json!({"method":method,"id":"test","params":params}))
            .unwrap();
        assert_eq!(reply["id"], "test");
        assert_eq!(reply["error"]["code"], code, "{method}: {params}");
    }
    assert!(server.request(json!({"method":false,"id":2})).is_none());
    assert_eq!(
        server.request(json!({"method":"shutdown","id":null})),
        Some(json!({"jsonrpc":"2.0","id":null,"result":null}))
    );
}

#[test]
fn full_sync_requires_a_valid_final_replacement_only_on_newer_versions() {
    let mut server = open();
    let change = |version, changes: Value| json!({"textDocument":{"uri":URI,"version":version}, "contentChanges":changes});
    for malformed in [
        Value::Null,
        json!([]),
        json!([{}]),
        json!([{"text":1}]),
        json!([{"range":null,"text":"wrong"}]),
        json!([{"range":{"start":{"line":0,"character":6},"end":{"line":0,"character":8}},"text":"12"}]),
    ] {
        for stale in [1, 2] {
            assert_eq!(
                server.dispatch("textDocument/didChange", &change(stale, malformed.clone())),
                Ok(Value::Null)
            );
        }
        assert_eq!(
            server.dispatch("textDocument/didChange", &change(3, malformed)),
            Err(INVALID)
        );
        assert_eq!(server.open[URI].doc.version, 2);
        assert_eq!(server.open[URI].doc.text, "foo = 42\n");
    }
    let updates = json!([{"range":null}, {"text":"ignored"}, {"text":"new"}]);
    assert_eq!(
        server.dispatch("textDocument/didChange", &change(3, updates)),
        Ok(Value::Null)
    );
    assert_eq!(server.open[URI].doc.version, 3);
    assert_eq!(server.open[URI].doc.text, "new");
}

#[test]
fn only_explicit_null_deletes_indexed_text() {
    for method in ["microlite/file", "microlite/stdlib"] {
        let mut server = Server::default();
        server
            .dispatch(method, &json!({"uri":URI,"text":"class Box; end"}))
            .unwrap();
        for malformed in [json!({"uri":URI}), json!({"uri":URI,"text":[]})] {
            assert_eq!(server.dispatch(method, &malformed), Err(INVALID));
            assert!(server.disk.contains_key(URI));
        }
        server
            .dispatch(method, &json!({"uri":URI,"text":null}))
            .unwrap();
        assert!(!server.disk.contains_key(URI));
    }
}

#[test]
fn cursor_range_and_reference_options_are_not_interchangeable() {
    let mut server = open();
    let at = json!({"line":0,"character":2});
    let file = json!({"uri":URI});
    let point = json!({"textDocument":file,"position":at});
    let range = json!({"textDocument":file,"range":{"start":at,"end":at}});
    for method in [
        "hover",
        "completion",
        "definition",
        "implementation",
        "typeDefinition",
        "signatureHelp",
        "documentHighlight",
        "prepareRename",
    ] {
        assert_eq!(
            server.dispatch(&format!("textDocument/{method}"), &range),
            Err(INVALID),
            "{method}"
        );
    }
    for method in [
        "textDocument/inlayHint",
        "textDocument/codeAction",
        "textDocument/references",
        "textDocument/rename",
    ] {
        assert_eq!(server.dispatch(method, &point), Err(INVALID), "{method}");
    }
    let mut reversed = range.clone();
    reversed["range"]["end"]["character"] = json!(0);
    for method in ["textDocument/inlayHint", "textDocument/codeAction"] {
        assert!(server.dispatch(method, &range).is_ok());
        assert_eq!(server.dispatch(method, &reversed), Err(INVALID));
    }
    assert_eq!(
        server.dispatch("microlite/autoEnd", &point),
        Ok(Value::Null)
    );
}
