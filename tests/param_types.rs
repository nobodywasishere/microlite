use microlite::Server;
use serde_json::{Value, json};

fn position(text: &str) -> Value {
    json!({"line":text.matches('\n').count(),"character":text.rsplit('\n').next().unwrap().encode_utf16().count()})
}

fn check(source: &str, expected: &str) {
    let (left, right) = source.split_once('¦').unwrap();
    let text = format!("{left}{right}");
    let uri = "file:///main.cr";
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":text
        }}}),
    );
    let reply = server
        .request(json!({"id":1,"method":"textDocument/inlayHint","params":{
            "textDocument":{"uri":uri}, "range":{"start":position(""),"end":position(&text)}
        }}))
        .unwrap();
    let hints = reply["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 1 && h["position"] == position(left))
        .map(|h| h["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    let label = if expected == ":" {
        ":".to_owned()
    } else {
        format!(": {expected}")
    };
    assert_eq!(hints, [label], "{source}\n{reply}");
}

// Callers can pass more than the default, so their types join it. A caller
// that agrees with the default adds nothing.
#[test]
fn arguments_extend_the_type_of_a_default() {
    for (default, ty, joined) in [
        ("42", "Int32", "~(Bool | Int32)"),
        ("[] of String", "Array(String)", "~(Array(String) | Bool)"),
        ("nil", "_", "~Bool?"),
    ] {
        for calls in ["", "run()", "run(unknown)"] {
            check(&format!("def run(n¦ = {default}); end\n{calls}"), ty);
        }
        check(&format!("def run(n¦ = {default}); end\nrun(false)"), joined);
    }
    check("def run(n¦ = 42); end\nrun(7)", "Int32");
}

#[test]
fn arguments_reach_the_parameter_they_bind() {
    for (example, ty) in [
        (
            "def send(label text¦, *, quiet = false); end\nsend(quiet: true, label: \"hi\")",
            "~String",
        ),
        (
            "def send(label text, *, quiet¦); end\nsend(quiet: true, label: \"hi\")",
            "~Bool",
        ),
        ("def send(a, b¦); end\nx = 1_i64\nsend 0, x", "~Int64"),
        (
            "class Worker\n def initialize(job¦); end\nend\nWorker.new(\"test\")\nOther.new(1)",
            "~String",
        ),
        (
            "class Worker\n def self.run(n¦); end\n def run(n); end\nend\nWorker.run(true)\nWorker.new.run(1)",
            "~Bool",
        ),
        (
            "class Worker\n def run(n¦); end\nend\nw = Worker.new\nw.run(1)\nrun(false)",
            "~Int32",
        ),
        // The constructor call does not establish the type of the field.
        (
            "class Worker\n def initialize(@job¦); end\nend\nWorker.new(\"test\")",
            "_",
        ),
    ] {
        check(example, ty);
    }
}

#[test]
fn typed_fields_and_yield_contracts_still_constrain_parameters() {
    check(
        "class Worker\n @job : String\n def initialize(@job¦); end\nend",
        "String",
    );
    check(
        "def scan(& : String ->); end\nscan { |item¦| item }",
        "String",
    );
}

#[test]
fn forwarded_arguments_use_only_the_type_declared_by_the_caller() {
    for (parameter, ty) in [("x", "_"), ("x = nil", "_"), ("x : String", "~String")] {
        check(
            &format!("def run(n¦); end\ndef pass({parameter}); run(x); end\npass(1)"),
            ty,
        );
    }
}

// What the body asks of a parameter holds for every caller.
#[test]
fn operations_in_the_body_outrank_the_arguments() {
    let lib = "class Asset\n def bytes : Int32; end\nend\n";
    check(
        &format!("{lib}def show(item¦); item.bytes; end\nshow(false)"),
        "~Asset",
    );
}

#[test]
fn calls_join_and_unresolved_or_ambiguous_calls_add_nothing() {
    for (example, ty) in [
        ("def run(n¦); end\nrun(1)\nrun(\"2\")", "~(Int32 | String)"),
        ("run(1)\ndef run(n¦); end\nrun(1)", "~Int32"),
        ("def run(n¦); end\nrun(1)\nrun(unknown)", "~Int32"),
        (
            "def run(n¦); end\nrun(unknown)\nrun(nil)\nrun(1)",
            "~Int32?",
        ),
        ("def run(n¦); end\nxs = [1, 2]\nrun(xs)", "~Array(Int32)"),
        ("def run(n¦); end\n# run(1)\n\"run(1)\"", "_"),
        ("def run(n¦); run(n); end", "_"),
        ("def run(n¦); run(1); end", "_"),
        ("def run(n¦); other(n); end\ndef other(n); run(n); end", "_"),
        (
            "def run(n¦); end\ndef run(n : String); end\nrun(\"x\")",
            "_",
        ),
        ("def run(&block¦); end\nrun { 1 }", "_"),
    ] {
        check(example, ty);
    }
}

// The result always leaves room for callers that were not read.
#[test]
fn a_file_with_many_calls_still_gives_an_open_type() {
    let calls = "run(1)\n".repeat(64);
    check(&format!("def run(n¦); end\n{calls}run(false)"), "~Int32");
}

#[test]
fn explicit_field_types_survive_ambiguous_constructor_calls() {
    check(
        "class Worker\n @enabled : Bool\n def initialize(@enabled¦ = true); end\n def initialize(name : String); end\nend\nWorker.new(\"job\")",
        "Bool",
    );
    check(
        "class Worker\n def initialize(@enabled¦ = true); end\n def initialize(name : String); end\nend\nWorker.new(\"job\")",
        "Bool",
    );
}

#[test]
fn deep_forwarding_stops_even_with_no_cycles() {
    let mut source = String::from("def step0(x¦) : Nil; end\n");
    for i in 1..=64 {
        source.push_str(&format!("def step{i}(x) : Nil; step{}(x); end\n", i - 1));
    }
    source.push_str("step64(1)");
    check(&source, "_");
}

#[test]
fn inherited_and_aliased_calls_reach_the_original_parameter() {
    const BASE: &str = "class Parent\n def convert(value¦); value; end\nend\n";
    for (child, ty) in [
        ("class Child < Parent; end", "~(Int32 | String)"),
        ("alias Child = Parent", "~(Int32 | String)"),
        (
            "class Child < Parent\n def convert(value); value; end\nend",
            "~Int32",
        ),
    ] {
        check(
            &format!("{BASE}{child}\nParent.new.convert(1)\nChild.new.convert(\"str\")"),
            ty,
        );
    }
}

#[test]
fn splat_bindings_are_collections_even_without_calls() {
    for calls in ["", "\nrun()", "\nrun(*unknown)"] {
        check(&format!("def run(*args¦); end{calls}"), "Tuple");
        check(&format!("def run(**opts¦); end{calls}"), "NamedTuple");
    }
}

// Each call supplies one tuple. Expectations match Crystal 1.22.3, except
// that the type stays open to calls in other files.
#[test]
fn calls_supply_the_elements_of_a_splat() {
    for (example, ty) in [
        ("def run(*args¦); end\nrun(123, true)", "~{Int32, Bool}"),
        (
            "def run(*args¦); end\nrun(1, \"a\")\nrun('c')",
            "~({Char} | {Int32, String})",
        ),
        (
            "def run(*args¦); end\nlist = {1, \"one\"}\nrun(*list)",
            "~{Int32, String}",
        ),
        (
            "def run(first, *rest¦, last); end\nrun('a', 1, 2, last: true)",
            "~{Int32, Int32}",
        ),
        (
            "class Worker\n def initialize(*parts¦); end\nend\nWorker.new(1, :a)",
            "~{Int32, Symbol}",
        ),
        (
            "def run(*args)\n item¦ = args[1]\nend\nrun(1, \"a\")",
            "~String",
        ),
        (
            "def run(**opts)\n item¦ = opts[:limit]\nend\nrun(limit: 4_u8)",
            "~UInt8",
        ),
        // A forwarded splat depends on another method's callers.
        (
            "def run(*args¦); end\ndef pass(*args); run(*args); end\npass(1)",
            "Tuple",
        ),
        // Every caller passes a tuple, so its methods have exact results.
        (
            "struct Tuple\n def empty? : Bool; end\nend\ndef run(*args)\n item¦ = args.empty?\nend\nrun(1)",
            "Bool",
        ),
    ] {
        check(example, ty);
    }
}

// Expectations match Crystal 1.22.3. The compiler rejects a union without
// an initial value.
#[test]
fn sum_and_product_keep_the_numeric_type_they_add() {
    let lib = "module Enumerable(T)\n  def sum\n    unknown(T)\n  end\n  def sum(& : T ->)\n    unknown(yield T)\n  end\n  def product\n    unknown(T)\n  end\nend\nclass Array(T)\n  include Enumerable(T)\nend\nstruct Tuple\n  include Enumerable(Union(*T))\nend\nclass String\n  def size : Int32; end\nend\n";
    for (example, ty) in [
        (
            "def total(*items : Int32)\n  sum¦ = items.sum\nend",
            "Int32",
        ),
        ("sum¦ = [1_i8].sum", "Int8"),
        ("sum¦ = [1.5].product", "Float64"),
        ("sum¦ = [\"a\"].sum(&.size)", "Int32"),
        ("sum¦ = [\"a\"].sum { |text| 1.5 }", "Float64"),
        ("sum¦ = [1, 1.5].sum", "_"),
        ("sum¦ = [true].sum", "_"),
    ] {
        check(&format!("{lib}{example}"), ty);
    }
}

#[test]
fn splat_restrictions_describe_elements_without_assuming_a_fixed_length() {
    let lib = "class Token\n  def value : String; end\nend\nmodule Items(T)\n  def each(& : T ->); end\nend\nstruct Tuple\n  include Items(Union(*T))\n  def size : Int32; end\nend\n";
    for calls in ["", "\nread(Token.new)", "\nread(Token.new, Token.new)"] {
        for (body, ty) in [
            ("copy¦ = tokens", "Tuple(*Token)"),
            ("count¦ = tokens.size", "Int32"),
            ("tokens.each { |item¦| item.value }", "Token"),
        ] {
            check(
                &format!("{lib}def read(*tokens : Token)\n  {body}\nend{calls}"),
                ty,
            );
        }
    }
    check(
        "def f(*args : *Tuple(Int32, Bool))\n copy¦ = args\nend",
        "Tuple(Int32, Bool)",
    );
    check(
        "def f(**options : Int32)\n copy¦ = options\nend",
        "NamedTuple",
    );
}

fn ask(server: &mut Server, method: &str, text: &str, at: &str) -> Value {
    let left = &text[..text.find(at).unwrap()];
    server
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":"file:///main.cr"},
                "position":position(left),
                "context":{"includeDeclaration":false}
            }}),
        )
        .unwrap()["result"]
        .take()
}

// An edit inside one method can change a parameter type in another. The
// types kept across the edit must follow it.
#[test]
fn an_edited_call_updates_the_parameter_it_reaches() {
    let text = |arg: &str| {
        format!(
            "class One\n  def name; end\nend\nclass Two\n  def name; end\nend\ndef take(item)\n  item.name\nend\ndef run\n  take({arg}.new)\n  nil\nend\n"
        )
    };
    let mut server = Server::default();
    let first = text("One");
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":"file:///main.cr","version":1,"text":first
        }}}),
    );
    for (version, next) in [(2, "One"), (3, "Two"), (4, "One")] {
        let now = text(next);
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":"file:///main.cr","version":version},
            "contentChanges":[{"text":now}]
        }}));
        let hover = ask(&mut server, "hover", &now, "item.name");
        assert_eq!(hover["contents"]["value"], format!("item : ~{next}"));
    }
}

// The combined type describes the declaration. Expectations match Crystal
// 1.22.3, or stay unknown.
#[test]
fn each_call_keeps_its_own_arguments_apart_from_other_callers() {
    let lib = "class One\n def name : Int32; end\nend\nclass Two\n def name : String; end\nend\ndef pick(x, y = 1)\n  x || y\nend\ndef same(x)\n  y = x\n  y\nend\ndef name_of(x)\n  x.name\nend\npick(nil)\npick(\"s\")\nsame(\"s\")\nsame('c')\nname_of(One.new)\n";
    for (call, ty) in [
        ("pick(nil, 'c')", "_"),
        ("same(1)", "Int32"),
        ("name_of(Two.new)", "String"),
    ] {
        check(&format!("{lib}result¦ = {call}"), ty);
    }
    check(
        "def pick(x¦, y = 1)\n  x\nend\npick(nil)\npick(\"s\", 'c')",
        "~String?",
    );
}

// Expectations match Crystal 1.22.3, or stay unknown.
#[test]
fn each_call_keeps_its_own_splat_apart_from_other_callers() {
    let lib = "module Enumerable(T)\n  def sum\n    unknown(T)\n  end\nend\nstruct Tuple\n  include Enumerable(Union(*T))\nend\ndef total(*values)\n  values.sum\nend\ndef all(*values)\n  values\nend\ndef options(**values)\n  values\nend\ndef limit(**values)\n  item = values[:limit]\n  item\nend\ntotal(1.5)\ntotal(1_u8, 2_u8)\nall(1.5)\noptions(name: 'c')\nlimit(limit: 4_u8)\n";
    for (call, ty) in [
        ("total(1, 2)", "_"),
        ("all(1, 2)", "{Int32, Int32}"),
        ("options(limit: 1)[:limit]", "Int32"),
        ("limit(limit: 1)", "Int32"),
    ] {
        check(&format!("{lib}result¦ = {call}"), ty);
    }
    check(
        &format!("{lib}def last(*values¦); end\nlast(1)\nlast('c')"),
        "~({Char} | {Int32})",
    );
}
