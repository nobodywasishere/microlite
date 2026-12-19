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

#[test]
fn default_types_are_independent_of_actual_arguments() {
    for (default, ty) in [
        ("42", "Int32"),
        ("[] of String", "Array(String)"),
        ("nil", "_"),
    ] {
        for calls in ["", "run()", "run(7)", "run(false)", "run(unknown)"] {
            check(&format!("def run(n¦ = {default}); end\n{calls}"), ty);
        }
    }
}

#[test]
fn named_arguments_keywords_and_constructors_never_constrain_declarations() {
    for example in [
        "def send(label text¦, *, quiet = false); end\nsend(quiet: true, label: \"hi\")",
        "def send(label text, *, quiet¦); end\nsend(quiet: true, label: \"hi\")",
        "def send(a, b¦); end\nx = 1_i64\nsend 0, x",
        "class Worker\n def initialize(@job¦); end\nend\nWorker.new(\"test\")\nOther.new(1)",
        "class Worker\n def self.run(n¦); end\n def run(n); end\nend\nWorker.run(true)\nWorker.new.run(1)",
        "class Worker\n def run(n¦); end\nend\nw = Worker.new\nw.run(1)\nrun(false)",
    ] {
        check(example, "_");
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
fn forwarded_arguments_do_not_propagate_to_the_definition() {
    for parameter in ["x", "x = false", "x = nil", "x : String"] {
        check(
            &format!("def run(n¦); end\ndef pass({parameter}); run(x); end\npass(1)"),
            "_",
        );
    }
}

#[test]
fn mixed_recursive_and_ambiguous_calls_leave_parameters_open() {
    for example in [
        "def run(n¦); end\nrun(1)\nrun(false)",
        "def run(n¦); end\nrun(1)\nrun(unknown)",
        "def run(n¦); end\nrun(unknown)\nrun(nil)\nrun(1)",
        "def run(n¦); end\nxs = [1, 2]\nrun(xs)",
        "def run(n¦); end\nrun([1])\nrun([false])",
        "def run(n¦); end\n# run(1)\n\"run(1)\"",
        "def run(n¦); run(n); end",
        "def run(n¦); end\ndef run(n : String); end\nrun(\"x\")",
        "def run(&block¦); end\nrun { 1 }",
    ] {
        check(example, "_");
    }
}

#[test]
fn never_infer_from_an_arbitrary_prefix() {
    let calls = "run(1)\n".repeat(64);
    check(&format!("def run(n¦); end\n{calls}run(false)"), "_");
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
fn inherited_and_aliased_calls_do_not_change_the_original_parameter() {
    const BASE: &str = "class Parent\n def convert(value¦); value; end\nend\n";
    for child in [
        "class Child < Parent; end",
        "alias Child = Parent",
        "class Child < Parent\n def convert(value); value; end\nend",
    ] {
        check(
            &format!("{BASE}{child}\nParent.new.convert(1)\nChild.new.convert(\"str\")"),
            "_",
        );
    }
}

#[test]
fn splat_bindings_are_collections_even_without_calls() {
    for calls in ["", "\nrun(123, true)", "\nrun()"] {
        check(&format!("def run(*args¦); end{calls}"), "Tuple");
        check(&format!("def run(**opts¦); end{calls}"), "NamedTuple");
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
