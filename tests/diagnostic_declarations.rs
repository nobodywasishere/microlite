//! Placement rules apply to declarations in the buffer, independent of indexing.
use microlite::Server;
use serde_json::{Value, json};

fn report(source: &str) -> Vec<Value> {
    let uri = "file:///app/declarations.cr";
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":source
        }}}),
    );
    let reply = server
        .request(json!({"id":1,"method":"textDocument/diagnostic",
        "params":{"textDocument":{"uri":uri}}}))
        .unwrap();
    reply["result"]["items"].as_array().unwrap().clone()
}

fn expect(marked: &str, code: &str) {
    let (before, rest) = marked.split_once('«').unwrap();
    let (token, after) = rest.split_once('»').unwrap();
    let items = report(&format!("{before}{token}{after}"));
    assert_eq!(items.len(), 1, "{marked}: {items:?}");
    let start = before.encode_utf16().count();
    let end = start + token.encode_utf16().count();
    assert_eq!(items[0]["code"], code, "{marked}: {items:?}");
    assert_eq!(
        items[0]["range"],
        json!({
            "start":{"line":0,"character":start},"end":{"line":0,"character":end}
        }),
        "{marked}"
    );
}

#[test]
fn constants_cannot_be_declared_in_methods_functions_or_other_constants() {
    for source in [
        "def f; «A» = 1; end",
        "def f; \"🍋\"; «::Foo::BAR» = 1; end",
        "def f; private «A» = 1; end",
        "def self.f; items.each { «A» = 1 }; end",
        "def f(x = call(«A» = 1)); end",
        "fun f; «A» = 1; end",
        "A = «B» = 1",
        "A = («B» = 1)",
        "A = call(«B» = 1)",
        "A = call { «B» = 1 }",
        "A = begin; 1; rescue; «B» = 2; end",
        "A = begin; 1; ensure; «B» = 2; end",
        "A = class Box; «B» = 1; end",
    ] {
        expect(source, "dynamic-constant");
    }
}

#[test]
fn require_uses_the_lexical_declaration_context() {
    for source in [
        "class Box; «require» \"a\"; end",
        "struct Box; «require» \"a\"; end",
        "module Box; if debug; «require» \"a\"; end; end",
        "class Box; def f; «require» \"a\"; end; end",
        "fun f; «require» \"a\"; end",
    ] {
        expect(source, "invalid-declaration");
    }
}

#[test]
fn nested_declarations_highlight_only_the_disallowed_keyword() {
    for source in [
        "def f; private «def» g; end; end",
        "def f; «abstract» def g; end",
        "def f; «macro» g; end; end",
        "def f; «fun» g; end; end",
        "def f; «class» C; def g; end; end; end",
        "def f; «struct» S; end; end",
        "fun f; «module» M; end; end",
        "def f; «enum» E; A; end; end",
        "def f; «lib» C; fun puts; end; end",
        "def f; «annotation» X; end; end",
        "def f; «alias» X = Int32; end",
        "def f; «include» M; end",
        "def f; «extend» M; end",
    ] {
        expect(source, "invalid-declaration");
    }
}

#[test]
fn valid_scopes_calls_mutations_and_unexpanded_macros_stay_quiet() {
    for source in [
        "require \"foo\"\nA = 1\nB = A + 1",
        "module M; class C; private A = 1; include X; extend Y; def f; end; end; end",
        "lib C; fun puts(x : UInt8*) : Int32; end",
        "enum E; One = 1; Two = 2; end",
        "A = enum E; B = 1; end",
        "A = lib C; B = 1; end",
        "enum E; A = foo(B = 1); end",
        "lib C; A = B = 1; end",
        "def f; x = A; A[0] = x; A.value = x; end",
        "def f; self.require \"foo\"; self.include(M); self.extend(M); end",
        "macro m; def f; A = 1; end; end",
        "def f; {% if debug %} require \"foo\" {% end %}; end",
        "def f; {% if debug %} A = 1 {% end %}; end",
        "def f; \"class C; end\"; end # A = 1",
    ] {
        assert_eq!(report(source), Vec::<Value>::new(), "{source}");
    }
}

#[test]
fn recovered_declarations_do_not_add_placement_errors() {
    for source in [
        "def f; A += 1; end",
        "def f; A = ; end",
        "def f; class C; end",
        "def f; require \"foo\";",
    ] {
        let items = report(source);
        assert!(!items.is_empty(), "{source}");
        assert!(
            items
                .iter()
                .all(|item| item["code"] != "dynamic-constant"
                    && item["code"] != "invalid-declaration"),
            "{source}: {items:?}"
        );
    }
}
