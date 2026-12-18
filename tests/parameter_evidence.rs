use microlite::Server;
use serde_json::{Value, json};

// Competing providers keep these operations structurally ambiguous.
// Only the inherited contract may identify a specific receiver.
const BASE: &str = r#"module Draw
  class Canvas
    def pixels : Int32; 1; end
  end
  class Screen
    def pixels : Int32; 1; end
  end
  class Shape; end
  class Circle < Shape; end
  class Square < Shape; end
  alias Glyph = Circle | Square

  class Painter
    def paint(canvas : Canvas, item : Shape, *opts); end
  end
end"#;

fn lookup(lib: &str, source: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server
        .request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr", "text":lib}}));
    let uri = "file:///main.cr";
    let (before, after) = source.split_once('¦').unwrap();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")
        }}}),
    );
    let reply=server.request(json!({"method":format!("textDocument/{feature}"), "id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":1+before.matches('\n').count(), "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn override_method(restriction: &str, expression: &str) -> String {
    format!(
        "class Preview < Draw::Painter\n  def paint(canvas, item : {restriction})\n    {expression}\n  end\nend"
    )
}

#[test]
fn inherited_evidence_survives_a_union_restriction_without_calls() {
    for restriction in [
        "Draw::Circle | Draw::Square",
        "Draw::Glyph",
        "Union(Draw::Circle, Draw::Square)",
    ] {
        let code = override_method(restriction, "can¦vas");
        let hint = lookup(BASE, &code, "hover");
        assert_eq!(
            hint["contents"]["value"], "canvas : ~Draw::Canvas",
            "{code}: {hint}"
        );
        let call = override_method(restriction, "canvas.pix¦els");
        let target = lookup(BASE, &call, "definition");
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{code}: {target}");
        assert_eq!(target[0]["range"]["start"], json!({"line":2,"character":8}));
    }
}

#[test]
fn a_partial_or_conflicting_parent_restriction_cannot_supply_an_unrelated_type() {
    for restriction in ["Draw::Circle | String", "Draw::Square?", "String | Bool"] {
        let code = override_method(restriction, "canvas.pix¦els");
        assert_eq!(lookup(BASE, &code, "definition"), json!([]), "{code}");
    }
    let lib = BASE.replace(
        "class Painter",
        "class Painter\n    def paint(canvas : String, item : Circle); end",
    );
    let code = override_method("Draw::Circle | Draw::Square", "can¦vas");
    assert_eq!(
        lookup(&lib, &code, "hover")["contents"]["value"],
        "canvas : _",
        "{code}"
    );
}

#[test]
fn incoming_calls_do_not_refine_or_override_an_inherited_contract() {
    let source = override_method("Draw::Circle", "can¦vas");
    for call in [
        "",
        "Preview.new.paint(1, Draw::Circle.new)",
        "Preview.new.paint(unknown, unknown)",
    ] {
        for (lib, body) in [
            (format!("{BASE}\n{call}"), source.clone()),
            (BASE.into(), format!("{source}\n{call}")),
        ] {
            let hover = lookup(&lib, &body, "hover");
            assert_eq!(
                hover["contents"]["value"], "canvas : ~Draw::Canvas",
                "{body}: {hover}"
            );
        }
    }
}

#[test]
fn reopened_classes_and_lexical_private_calls_do_not_narrow_an_untyped_declaration() {
    let caller = r#"class Output
  def run(data : Int32)
    send(data)
    send(data, true)
    send(unknown)
  end
  def self.launch(data : Bool)
    self.send(data)
  end
end
class Job
  def report(output : Output)
    output.send("ok")
  end
end"#;
    for visibility in ["", "private "] {
        for name in ["send", "self.send"] {
            let method = format!("class Output\n  {visibility}def {name}(item); it¦em; end\nend");
            for overload in [
                "",
                "item : Bool",
                "item, mode",
                "*args",
                "item, *, label",
                "item, &",
            ] {
                let body = if overload.is_empty() {
                    method.clone()
                } else {
                    format!("{method}\nclass Output\n  def {name}({overload}); end\nend")
                };
                assert_eq!(
                    lookup(caller, &body, "hover")["contents"]["value"],
                    "item : _",
                    "{body}"
                );
            }
        }
    }
}

#[test]
fn cross_file_inputs_do_not_export_their_type_parameters_or_receiver_types() {
    let source = "class Sink\n  def take(item); it¦em; end\nend";
    for ty in [
        "T",
        "Array(T)",
        "Hash(String, Array(U))",
        "T | Bool",
        "Array(T | String?)",
        "String",
        "::T",
        "Nested::T",
    ] {
        let lib = format!(
            r#"class T
  def mark; end
end
module Nested
  class T; def mark; end; end
end
class Driver(T, U)
  def initialize(@sink : Sink, @payload : {ty}); end
  def run(value : U) forall U
    @sink.take(@payload)
    @sink.take(value)
    @sink.take([] of U)
  end
end"#
        );
        assert_eq!(
            lookup(&lib, source, "hover")["contents"]["value"],
            "item : _",
            "{ty}"
        );
        let call = source.replace("it¦em", "item.ma¦rk");
        assert_eq!(lookup(&lib, &call, "definition"), json!([]), "{ty}");
    }
}

#[test]
fn neither_inherited_nor_overridden_methods_import_argument_types() {
    let lib = r#"class Buffer
  def frame(&); yield; end
  def text; end
end
class FileBuffer
  def text; end
end
abstract class Printer
  def print(buf : Buffer)
    buf.frame { render(buf) }
  end
  abstract def render(io)
end"#;
    let method = "class Pretty < Printer\n def render(io); i¦o; end\nend";
    let base = "abstract class Printer\n def render(io); i¦o; end\nend";
    let child = lib
        .replace("abstract class Printer", "class Pretty < Printer")
        .replace("abstract def render(io)", "");
    for (caller, callee) in [(lib, method), (child.as_str(), base)] {
        for call in ["render(buf)", "self.render(buf)", "render(Buffer.new)"] {
            let caller = caller.replace("render(buf)", call);
            assert_eq!(
                lookup(&caller, callee, "hover")["contents"]["value"],
                "io : _",
                "{caller}"
            );
            let use_site = callee.replace("i¦o", "io.te¦xt");
            assert_eq!(
                lookup(&caller, &use_site, "definition"),
                json!([]),
                "{caller}"
            );
        }
    }
}

#[test]
fn block_inputs_and_locals_in_a_different_file_stay_local() {
    let lib = r#"class Builder
  def start(arg : Bool)
    configure do |arg|
      install(arg)
    end
  end
  def configure(& : String ->); yield "value"; end
  def run
    compiler = make_compiler
    install(compiler)
  end
  def make_compiler; Engine.new; end
end
class Engine
  def debug!; end
end
class Logger
  def debug!; end
end"#;
    let method = "class Builder\n  private def install(opts); o¦pts; end\nend";
    for candidate in [
        lib.to_string(),
        lib.replace("compiler = make_compiler", "compiler = Engine.new"),
        lib.replace("install(arg)", &"install(arg)\n".repeat(65)),
    ] {
        assert_eq!(
            lookup(&candidate, method, "hover")["contents"]["value"],
            "opts : _",
            "{candidate}"
        );
        let call = method.replace("o¦pts", "opts.de¦bug!");
        assert_eq!(
            lookup(&candidate, &call, "definition"),
            json!([]),
            "{candidate}"
        );
    }
}
