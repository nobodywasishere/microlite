use super::*;

const URI: &str = "file:///workspace/main.cr";

fn open() -> Server {
    let mut server = Server::default();
    let notification = json!({"method":"textDocument/didOpen", "params":{
        "textDocument":{"uri":URI,"version":2,"text":"foo = 42\n"}
    }});
    assert!(server.request(notification).is_none());
    assert_eq!(server.open_file(URI).unwrap().doc.version, 2);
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
        assert_eq!(server.open_file(URI).unwrap().doc.version, 2);
        assert_eq!(server.open_file(URI).unwrap().doc.text, "foo = 42\n");
    }
    let updates = json!([{"range":null}, {"text":"ignored"}, {"text":"new"}]);
    assert_eq!(
        server.dispatch("textDocument/didChange", &change(3, updates)),
        Ok(Value::Null)
    );
    assert_eq!(server.open_file(URI).unwrap().doc.version, 3);
    assert_eq!(server.open_file(URI).unwrap().doc.text, "new");
}

#[test]
fn only_explicit_null_deletes_indexed_text() {
    for op in ["file", "stdlib"] {
        let mut server = Server::default();
        let parse = |params: Value| serde_json::from_value(json!({"op":op,"params":params}));
        server
            .host(parse(json!({"uri":URI,"text":"class Box; end"})).unwrap())
            .unwrap();
        for malformed in [json!({"uri":URI}), json!({"uri":URI,"text":[]})] {
            assert!(parse(malformed).is_err());
            assert!(server.disk_indexes().contains_key(URI));
        }
        server
            .host(parse(json!({"uri":URI,"text":null})).unwrap())
            .unwrap();
        assert!(!server.disk_indexes().contains_key(URI));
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
        server.dispatch("textDocument/onTypeFormatting", &point),
        Err(INVALID)
    );
}

#[test]
fn cancelled_queries_leave_no_partial_results_and_edits_are_never_skipped() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut server = open();
    let text = format!(
        "foo = 42\n{}def take(x); end\ntake(1, 2)\n",
        "foo.meow\n".repeat(64)
    );
    let edit = json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":URI,"version":3},"contentChanges":[{"text":text}]
    }});
    server.request_cancellable(edit, || true);
    assert_eq!(server.open_file(URI).unwrap().doc.version, 3);
    let at = json!({"textDocument":{"uri":URI},"position":{"line":0,"character":1},
        "context":{"includeDeclaration":true},
        "range":{"start":{"line":0,"character":0},"end":{"line":65,"character":0}}});
    for method in ["references", "inlayHint", "diagnostic"] {
        let query = json!({"method":format!("textDocument/{method}"),"id":"active","params":at});
        // Interrupt the traversal after some work. A check confined to the
        // request boundaries would miss this cancellation entirely.
        let checks = AtomicUsize::new(0);
        let response = server
            .request_cancellable(query.clone(), move || {
                checks.fetch_add(1, Ordering::Relaxed) >= 12
            })
            .unwrap();
        assert_eq!(response["id"], "active");
        assert_eq!(response["error"]["code"], -32800, "{method}: {response}");
        assert!(server.reference_cache_empty());
        assert!(server.open_file(URI).unwrap().report.get().is_none());
        assert!(server.type_cache_empty());
    }

    let result =
        |method: &str| json!({"method":format!("textDocument/{method}"),"id":"active","params":at});
    let references = server.request(result("references")).unwrap();
    assert_eq!(references["result"].as_array().unwrap().len(), 65);
    let hints = server.request(result("inlayHint")).unwrap();
    assert_eq!(hints["result"][0]["label"], ": Int32");
    let report = server.request(result("diagnostic")).unwrap();
    assert!(!report["result"]["items"].as_array().unwrap().is_empty());
}

#[test]
fn interrupted_macro_expansion_never_publishes_a_partial_graph() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut s = Server::default();
    let text = (0..40)
        .map(|i| format!("{{% if true %}}def call_{i}; end{{% end %}}\n"))
        .collect::<String>()
        + "call_39";
    s.load_project_cache(&[]);
    s.load_graph_cache(&[]);
    s.index_source(URI, Some(&text), None);
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":URI,"text":text,"version":1}}}));
    let query = json!({"id":1,"method":"textDocument/definition","params":{"textDocument":{"uri":URI},"position":{"line":40,"character":2}}});
    let checks = AtomicUsize::new(0);
    let interrupted = s
        .request_cancellable(query.clone(), move || {
            checks.fetch_add(1, Ordering::Relaxed) >= 12
        })
        .unwrap();
    assert_eq!(interrupted["error"]["code"], -32800);
    assert_eq!(s.live_file_count(), 0);
    assert!(s.take_graph_cache().is_none());
    let retry = s.request(query).unwrap();
    assert_eq!(retry["result"][0]["range"]["start"]["line"], 39, "{retry}");
    assert!(s.take_graph_cache().is_some());
}

#[test]
fn lsp_clients_cannot_supply_host_operations() {
    let mut server = Server::default();
    for name in [
        "autoEnd",
        "file",
        "stdlib",
        "indexing",
        "macroRequests",
        "macroInput",
        "invalidateRuns",
        "beginExpansions",
        "expansions",
        "loadSdkCache",
        "barrier",
    ] {
        let reply = server
            .request(json!({
                "id": 1, "method": format!("microlite/{name}"), "op": "file",
                "params": {"uri": URI, "text": "class Injected; end"}
            }))
            .unwrap();
        assert_eq!(reply["error"]["code"], -32601, "{name}");
        assert!(server.disk_indexes().is_empty());
    }
}
