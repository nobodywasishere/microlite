//! Crystal expressions must retain their boundaries and parse without recovery.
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

fn check_inline(source: &str, kind: &str) -> Document {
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
    doc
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

#[test]
fn percent_arrays_keep_delimiter_escapes_and_word_boundaries() {
    for (source, count) in [
        ("%W{\n}", 0),
        (r"%W{one\ two}", 1),
        (r"%W{one{} two}", 2),
        (r"%W{\{one two\}}", 2),
        (r"%W[a\nb a\tb a\rb a\u{61}b]", 4),
        ("%W[a\\\n  b]", 1),
        (r"%w{\{one two\}}", 2),
        (r"%i(\(one two\) three\ four)", 3),
        ("%w[a\\\n  b]", 2),
    ] {
        let doc = check_inline(source, "array");
        let array = doc.tree.root_node().named_child(0).unwrap();
        let kind = if source.starts_with("%i") {
            "symbol"
        } else {
            "string"
        };
        assert_eq!(array.named_child_count(), count, "{source}");
        for word in array.named_children(&mut array.walk()) {
            assert_eq!(word.kind(), kind, "{source}");
        }
    }
}

#[test]
fn only_uppercase_word_arrays_interpolate() {
    for source in [
        "%w[one #{two} three]",
        "%i[one #{two} three]",
        "%W[one #{two} three]",
        "%W[one a#{%w(two three)}b four]",
    ] {
        let doc = check_inline(source, "array");
        let array = doc.tree.root_node().named_child(0).unwrap();
        assert_eq!(array.named_child_count(), 3, "{source}");
        let word = array.named_child(1).unwrap();
        assert_eq!(
            word.named_children(&mut word.walk())
                .any(|n| n.kind() == "interpolation"),
            source.starts_with("%W"),
            "{source}"
        );
    }
    for source in [r"%W{one\}", r"%w[one\]", "%W[#{name]"] {
        assert!(
            !diagnostics(source).as_array().unwrap().is_empty(),
            "{source}"
        );
    }
}
