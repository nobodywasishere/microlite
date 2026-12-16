use serde_json::{Value, json};
use uvite::Server;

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
    assert_eq!(hints, [format!(": {expected}")], "{source}\n{reply}");
}

#[test]
fn defaults_and_calls_are_both_evidence() {
    check("def run(n¦ = 42); end", "Int32");
    check("def run(n¦ = 42); end\nrun()\nrun(7)", "Int32");
    check("def run(n¦ = 42); end\nrun(false)", "Bool | Int32");
    check("def run(n¦ = nil); end", "_");
    check("def run(n¦ = nil); end\nrun(7)", "Int32?");
    check("def run(n¦); end\nrun(nil)\nrun(true)", "Bool?");
    check("def run(n¦ = [] of String); end", "Array(String)");
    check("def run(n¦); end\nxs = [1, 2]\nrun(xs)", "Array(Int32)");
    check(
        "def run(n¦); end\nrun([1])\nrun([false])",
        "Array(Bool) | Array(Int32)",
    );
}

#[test]
fn named_arguments_use_external_names_and_keyword_only_positions() {
    check(
        "def send(label text¦, *, quiet = false); end\nsend(quiet: true, label: \"hi\")",
        "String",
    );
    check(
        "def send(label text, *, quiet¦); end\nsend(quiet: true, label: \"hi\")",
        "Bool",
    );
    check("def send(a, b¦); end\nx = 1_i64\nsend 0, x", "Int64");
}

#[test]
fn match_the_receiver_including_class_methods_and_constructors() {
    check(
        "class Worker\n def initialize(@job¦); end\nend\nWorker.new(\"test\")\nOther.new(1)",
        "String",
    );
    check(
        "class Worker\n @job : String\n def initialize(@job¦); end\nend",
        "String",
    );
    check(
        "class Worker\n def self.run(n¦); end\n def run(n); end\nend\nWorker.run(true)\nWorker.new.run(1)",
        "Bool",
    );
    check(
        "class Worker\n def run(n¦); end\nend\nw = Worker.new\nw.run(1)\nrun(false)",
        "Int32",
    );
}

#[test]
fn propagate_restrictions_and_forwarded_arguments() {
    check(
        "def scan(& : String ->); end\nscan { |item¦| item }",
        "String",
    );
    check(
        "def run(n¦); end\ndef pass(x); run(x); end\npass(1)",
        "Int32",
    );
    check(
        "def run(n¦); end\ndef pass(x = false); run(x); end\npass(1)",
        "Bool | Int32",
    );
    check(
        "def run(n¦); end\ndef pass(x = nil); run(x); end\npass(1)",
        "Int32?",
    );
    check(
        "def run(n¦); end\ndef pass(x : String); run(x); end",
        "String",
    );
}

#[test]
fn partial_or_mixed_arguments_retain_all_known_types() {
    check("def run(n¦); end\nrun(1)\nrun(false)", "Bool | Int32");
    check("def run(n¦); end\nrun(1)\nrun(unknown)", "Int32 | _");
    check("def run(n¦ = nil); end\nrun(unknown)", "Nil | _");
    check(
        "def run(n¦); end\nrun(unknown)\nrun(nil)\nrun(1)",
        "Int32 | Nil | _",
    );
}

#[test]
fn unresolved_ambiguous_or_recursive_parameters_stay_unknown() {
    for example in [
        "def run(n¦); end\n# run(1)\n\"run(1)\"",
        "def run(n¦); run(n); end",
        "def run(n¦); end\ndef run(n : String); end\nrun(\"x\")",
        "def run(*args¦); end\nrun(1, 2)",
        "def run(**opts¦); end\nrun(n: 1)",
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
        "_",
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
fn inherited_and_aliased_calls_contribute_only_to_the_method_they_resolve() {
    const BASE: &str = "class Parent\n def convert(value¦); value; end\nend\n";
    for child in ["class Child < Parent; end", "alias Child = Parent"] {
        check(
            &format!("{BASE}{child}\nChild.new.convert(\"str\")"),
            "String",
        );
        check(
            &format!("{BASE}{child}\nParent.new.convert(1)\nChild.new.convert(\"str\")"),
            "Int32 | String",
        );
    }
    check(
        &format!(
            "{BASE}class Child < Parent\n def convert(value); value; end\nend\nParent.new.convert(1)\nChild.new.convert(\"str\")"
        ),
        "Int32",
    );
}
