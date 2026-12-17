//! Inline Crystal blocks must retain their boundaries and parse without recovery.
use microlite::{Server, document::Document, parser};
use serde_json::{Value, json};

fn diagnostics(source: &str) -> Value {
    let mut server = Server::default();
    let uri = "file:///app/inline.cr";
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":source}
    }}));
    let reply = server
        .request(json!({"id":1,"method":"textDocument/diagnostic",
        "params":{"textDocument":{"uri":uri}}}))
        .unwrap();
    reply["result"]["items"].clone()
}

fn check_inline(source: &str, kind: &str) {
    let text = format!("{source}\ndef after; 1; end");
    let doc = Document::new(&mut parser(), text.clone(), 1);
    let root = doc.tree.root_node();
    assert!(!root.has_error(), "{source}: {}", root.to_sexp());
    assert_eq!(root.named_child_count(), 2, "{source}");
    let block = root.named_child(0).unwrap();
    assert_eq!(block.kind(), kind, "{source}");
    assert_eq!(block.end_byte(), source.len(), "{source}");
    assert_eq!(
        root.named_child(1).unwrap().kind(),
        "method_def",
        "{source}"
    );
    assert_eq!(diagnostics(&text), json!([]), "{source}");
}

#[test]
fn inline_macro_delimiters_preserve_nesting_and_modifiers() {
    for source in [
        "macro foo;end",
        "macro foo=;end",
        "macro foo(x, *args);{{ x }};end",
        "macro foo;bar{% if x %}body{% end %}baz;end",
        "macro foo;def bar;1;end;end",
        "macro foo;if %var;true;end;end",
        "macro foo;%var if true;end",
        "macro foo;%var unless true;end",
        "macro foo;%var{}end",
        "macro foo;%var{1, x} = hello;end",
        "macro foo;\"text;end\";end",
    ] {
        check_inline(source, "macro_def");
    }
}

#[test]
fn semicolons_separate_branch_headers_and_clauses() {
    for source in [
        "case 1; when 1; 2; else; 3; end",
        "case;when true;1;end",
        "case value;;when 1, 2 then 3;end",
        "case value;in Bool;1;end",
        "case / /; when / /; / /; else; / /; end",
    ] {
        check_inline(source, "case");
    }
    check_inline("select;when channel.receive;1;end", "select");
}

#[test]
fn missing_outer_end_still_reports_a_diagnostic() {
    for source in ["macro foo;def bar;1;end", "case 1;when 1;2"] {
        assert!(
            !diagnostics(source).as_array().unwrap().is_empty(),
            "{source}"
        );
    }
}
