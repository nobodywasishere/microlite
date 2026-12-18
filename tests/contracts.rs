//! Exercise closed and dirty dependencies through the public language server.
use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";
const LIB: &str = "file:///app/lib.cr";
const API: &str = r#"module Api
  class Input
    def label : String; ""; end
  end
  def self.consume(value : Input); end
end"#;

fn query(server: &mut Server, feature: &str, line: usize, character: usize) -> Value {
    let reply = server
        .request(json!({"id":1,"method":format!("textDocument/{feature}"),
            "params":{"textDocument":{"uri":MAIN}, "position":{"line":line, "character":character},
            "range":{"start":{"line":0, "character":0},"end":{"line":line,"character":character}}}
        }))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn workspace(lib: &str, source: &str) -> Server {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":lib}}));
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":MAIN,"version":1,"text":format!("require \"./lib\"\n{source}\n")
        }}}),
    );
    server
}

fn hover(lib: &str, body: &str) -> Value {
    let mut server = workspace(lib, &format!("def show(item)\n  {body}\nend"));
    query(&mut server, "hover", 1, 10)["contents"]["value"].clone()
}

#[test]
fn infer_a_parameter_from_its_own_body_without_an_entrypoint() {
    let source = "def show(item)\n  Api.consume(item)\n  label = item.label\n  label\nend";
    for calls in ["", "show(true)", "show(unknown)\nshow(Api::Input.new)"] {
        let mut server = workspace(API, &format!("{source}\n{calls}"));
        let hover = query(&mut server, "hover", 1, 10);
        assert_eq!(hover["contents"]["value"], "item : ~Api::Input", "{hover}");
        let target = query(&mut server, "definition", 3, 17);
        assert_eq!(target[0]["uri"], LIB, "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], 2);
        let hints = query(&mut server, "inlayHint", 5, 3);
        let types: Vec<_> = hints
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["kind"] == 1)
            .map(|h| &h["label"])
            .collect();
        assert_eq!(
            types,
            [
                &json!(": ~Api::Input"),
                &json!(": ~String"),
                &json!(": ~String")
            ]
        );
    }
}

#[test]
fn map_external_labels_named_only_arguments_and_block_shapes() {
    let api = r#"module Api
  class Input; end
  def self.accept(key, *, value payload : Input); end
  def self.accept(key, *, other payload : String); end
  def self.accept(key, *, value payload : Bool, &); end
end"#;
    assert_eq!(
        hover(api, "Api.accept(1, value: item)"),
        "item : ~Api::Input"
    );
    assert_eq!(hover(api, "Api.accept(1, other: item)"), "item : ~String");
    assert_eq!(
        hover(api, "Api.accept(1, value: item) { true }"),
        "item : ~Bool"
    );
    assert_eq!(hover(api, "Api.accept(1, unknown: item)"), "item : _");
}

#[test]
fn generic_receiver_specialization_is_lexically_scoped() {
    let lib = "class Buffer(T)\n  def write(item : T); end\nend";
    let mut server = workspace(
        lib,
        "def send(item, target : Buffer(Array(String)))\n  target.write(item)\nend",
    );
    assert_eq!(
        query(&mut server, "hover", 1, 10)["contents"]["value"],
        "item : ~Array(String)"
    );
}

#[test]
fn incompatible_overloads_and_unrestricted_fallbacks_keep_the_input_open() {
    for restriction in ["", " : _", " : Bool"] {
        let lib = format!("{API}\nmodule Api\n def self.consume(value{restriction}); end\nend");
        assert_eq!(hover(&lib, "Api.consume(item)"), "item : _", "{lib}");
    }
    let mut server = workspace(API, "def show(item)\n  Api.consume(item)\n  item\nend");
    assert_eq!(
        query(&mut server, "hover", 1, 10)["contents"]["value"],
        "item : ~Api::Input"
    );
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{
        "uri":LIB,"version":1,"text":format!("{API}\nmodule Api\n def self.consume(value); end\nend")
    }}}));
    assert_eq!(
        query(&mut server, "hover", 1, 10)["contents"]["value"],
        "item : _"
    );
    server.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":LIB}}}));
    assert_eq!(
        query(&mut server, "hover", 1, 10)["contents"]["value"],
        "item : ~Api::Input"
    );
}

#[test]
fn nested_guards_reassignments_and_free_variables_are_not_global_restrictions() {
    for body in [
        "item = 1\n  Api.consume(item)",
        "item = 1 if changed\n  Api.consume(item)",
        "Api.consume(item) if item.is_a?(Api::Input)",
        "return unless item.is_a?(Api::Input)\n  Api.consume(item)",
        "items.each { |item| Api.consume(item) }",
        "Api.consume(item.label)",
        "Api.consume(item, 1)",
        "Api.consume(*item)",
        "Api.consume(other)",
        "Api.consume(item)\n  Api.consume_bool(item)",
    ] {
        // A second provider ensures .label alone cannot identify item.
        let lib = format!(
            "{API}\nclass Other\n def label : String; end\nend\nmodule Api\n def self.consume_bool(value : Bool); end\nend"
        );
        assert_eq!(hover(&lib, body), "item : _", "{body}");
    }
    assert_eq!(
        hover("def consume(value : T) forall T; end", "consume(item)"),
        "item : _"
    );
}

#[test]
fn a_local_receiver_requires_only_its_forwarded_input_and_preserves_call_bindings() {
    let lib = "class Sink\n def print(value : String); end\nend";
    let mut server = workspace(
        lib,
        "def relay(item, outbox : Sink)\n  outbox.print(item)\n  item\nend\nrelay(\"abc\", Sink.new)",
    );
    let declaration = query(&mut server, "hover", 1, 5);
    assert_eq!(
        declaration["contents"]["value"],
        "def relay(item : ~String, outbox : Sink) : ~String"
    );
    let invocation = query(&mut server, "hover", 5, 2);
    assert_eq!(
        invocation["contents"]["value"],
        "def relay(item, outbox : Sink) : String"
    );
}

#[test]
fn reject_conflicting_repeated_slots_macro_inputs_and_shadowed_type_names() {
    assert_eq!(
        hover(
            "def publish(a : Bool, b : String); end",
            "publish(item, item)"
        ),
        "item : _"
    );
    assert_eq!(
        hover(
            "def publish(a : Bool, b : Bool); end",
            "publish(item, item)"
        ),
        "item : ~Bool"
    );
    assert_eq!(
        hover(
            "macro publish(arg : StringLiteral); nil; end",
            "publish(item)"
        ),
        "item : _"
    );
    assert_eq!(
        hover(
            "class T; end\ndef publish(arg : Array(T)) forall T; end",
            "publish(item)"
        ),
        "item : _"
    );
}

#[test]
fn no_evidence_is_taken_from_a_truncated_body_or_unmapped_splat() {
    let long = format!(
        "Api.consume(item)\n{}Api.other(item)",
        "consume(1)\n".repeat(130)
    );
    assert_eq!(hover(API, &long), "item : _");
    assert_eq!(
        hover("def publish(*args : String); end", "publish(item)"),
        "item : _"
    );
    assert_eq!(
        hover("def publish(**args : Bool); end", "publish(value: item)"),
        "item : _"
    );
}
