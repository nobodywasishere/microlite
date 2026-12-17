//! Crystal's grammar accepts some declaration lists that its parser rejects.
use microlite::Server;
use serde_json::{Value, json};

fn report(source: &str) -> Vec<Value> {
    let mut server = Server::default();
    let uri = "file:///app/parameters.cr";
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

// Mark the exact token, including cases with non-BMP text before the error.
fn expect(marked: &str, code: &str, message: &str) {
    let (before, rest) = marked.split_once('«').unwrap();
    let (token, after) = rest.split_once('»').unwrap();
    let items = report(&format!("{before}{token}{after}"));
    assert_eq!(items.len(), 1, "{marked}: {items:?}");
    let item = &items[0];
    assert_eq!(item["code"], code, "{marked}: {item}");
    assert!(
        item["message"].as_str().unwrap().contains(message),
        "{marked}: {item}"
    );
    let line = before.matches('\n').count();
    let start = before.rsplit('\n').next().unwrap().encode_utf16().count();
    let end = start + token.encode_utf16().count();
    assert_eq!(
        item["range"],
        json!({
            "start":{"line":line,"character":start},"end":{"line":line,"character":end}
        }),
        "{marked}"
    );
}

#[test]
fn defaults_apply_to_remaining_positional_parameters() {
    for source in [
        "def f(x : String = \"🍋\", «y» : Int32); end",
        "def self.f(x = 1, # comment\n  label «@y»); end",
        "abstract def f(x = 1, «y»)",
        "macro f(a, b = false, «c»); end",
    ] {
        expect(source, "invalid-parameter", "default value");
    }
}

#[test]
fn splat_boundaries_follow_crystal_parameter_order() {
    for source in ["def f(*a, «*b»); end", "macro f(*, x, «*more»); end"] {
        expect(source, "invalid-parameter", "one splat");
    }
    for source in [
        "def f(x, «*»); end",
        "def f(«*», **opts); end",
        "macro f(«*», &block); end",
    ] {
        expect(source, "invalid-parameter", "bare '*'");
    }
    for source in [
        "def f(**opts, «x»); end",
        "def f(**opts, «*args»); end",
        "macro f(**opts, «**more»); end",
    ] {
        expect(source, "invalid-parameter", "after a double splat");
    }
}

#[test]
fn explicit_external_names_must_differ_from_internal_names() {
    for source in [
        "def f(x «x»); end",
        "def initialize(x «@x»); end",
        "def f(x «@@x»); end",
        "macro f(x «x»); end",
    ] {
        expect(source, "invalid-parameter", "external name");
    }
}

#[test]
fn only_identifier_setters_restrict_the_parameter_count_and_block() {
    for source in [
        "def self.value=(x, «y»); end",
        "def value=(«*args»); end",
        "def value=(«**opts»); end",
        "abstract def value=(«&block»)",
    ] {
        expect(source, "invalid-parameter", "Setter");
    }
}

#[test]
fn type_variables_are_unique_in_their_own_declaration() {
    for source in [
        "class Box(T, «T»); end",
        "struct Box(T, *«T»); end",
        "module Box(*T, U, «T»); end",
        "def f(x : T) : T forall T, «T»; end",
        "abstract def f(x : T) forall T, U, «T»",
    ] {
        expect(source, "duplicate-name", "type parameter 'T'");
    }
    expect(
        "struct Box(*A, «*B»); end",
        "invalid-type-parameter",
        "one splat",
    );
    expect(
        "class «Box()»; end",
        "invalid-type-parameter",
        "at least one",
    );
    expect("class Box(«Foo::T»); end", "invalid-type-parameter", "name");
    expect("module Box(«3»); end", "invalid-type-parameter", "name");
}

#[test]
fn declarations_are_distinct_from_type_arguments_calls_and_blocks() {
    for source in [
        "def f(a = 1, b = 2, &); end",
        "def f(x = 1, **opts, &block); end",
        "def f(x = 1, *, y, z = 2, t, &); end",
        "def f(*args, z, w = 3, t, **kwargs, &block); end",
        "def f(x = 1, # note\n *args, missing); end",
        "def f(x @y, y @@z); end",
        "macro f(x = 1, *args, y, **opts, &block)\n  {{ args }}\nend",
        "def value=(x); end\ndef []=(key, value); end\ndef ==(other); end",
        "class Box(T, *U); end\nstruct Other(T); end",
        "def f(x : Hash(T, T)) : T forall T; x.first; end",
        "Hash(String, String).new",
        "StaticArray(Int32, 4).new(0)",
        "->f(Int32, Int32)",
        "send(*xs, *ys, **opts)",
        "items.each { |a, (b, *rest), *more| a }",
        "items.each { |_, _| next }",
        "->(x : Int32, y : Int32) { x + y }",
        "lib C; fun f(Int32, Int32); end",
    ] {
        assert_eq!(report(source), Vec::<Value>::new(), "{source}");
    }
}

#[test]
fn parser_errors_suppress_list_checks_without_hiding_other_declarations() {
    for source in [
        "def f(x = 1,, y); end",
        "def f(*a = 1, *b); end",
        "class Box(T,,T); end",
    ] {
        let items = report(&format!("{source}\ndef g(x x); end"));
        assert_eq!(items.len(), 2, "{source}: {items:?}");
        assert_ne!(items[0]["code"], "invalid-parameter");
        assert_ne!(items[0]["code"], "duplicate-name");
        assert_eq!(items[1]["code"], "invalid-parameter");
        assert_eq!(items[1]["range"]["start"]["line"], 1);
    }
}

#[test]
fn definitions_cannot_replace_crystal_pseudo_methods() {
    for name in ["!", "as", "as?", "is_a?", "nil?", "responds_to?"] {
        for head in ["def", "def self.", "macro"] {
            let sep = if head.ends_with('.') { "" } else { " " };
            expect(
                &format!("{head}{sep}«{name}»; end"),
                "invalid-definition",
                "pseudo-method",
            );
        }
    }
    assert!(report("x.is_a?(String)\nx.nil?\n!x\nx.as?(String)").is_empty());
}

#[test]
fn distinguish_missing_header_separators_from_same_line_bodies() {
    for text in ["def f «x»; end", "def self.f «end»", "def f «1»; end"] {
        expect(text, "invalid-definition", "newline");
    }
    for text in [
        "def f«:»String; end",
        "def f(x) «:»Int32; end",
        "def f()«:»Foo; end",
    ] {
        expect(text, "invalid-definition", "space");
    }
    for text in [
        "def f(); :value; end",
        "def self.f # comment\r\n :value\r\nend",
        "def f() 1 end",
        "def f : String; \"ok\"; end",
        "def f(x : T) : T forall T; x; end",
        "def f : Symbol; :ok; end",
        "def end; end",
    ] {
        assert!(report(text).is_empty(), "{text}");
    }
}

#[test]
fn restrictions_are_checked_only_where_they_apply() {
    expect("macro f(x : «Int32»); end", "invalid-parameter", "macro");
    expect("def f(«_» x); end", "invalid-parameter", "name");
    expect(
        "def f(x = «v : Int32»); end",
        "invalid-parameter",
        "default",
    );
    expect("def f(x : «*Int32»); end", "invalid-parameter", "splat");
    expect("x { |*a, «*b»| }", "invalid-parameter", "splat");
    assert!(report("def f(*xs : *T) forall T; end\nitems.each { |_, _| next }").is_empty());
}
