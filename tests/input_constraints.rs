//! Constraints from a method's own operations, independent of all incoming calls.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = "file:///app/lib.cr";
const API: &str = r#"module Api
  class Input
    def label; end
    def drain; end
  end
  class Other
    def label; end
  end
  def self.consume(value : Input); end
  def self.value=(value : Input); end
  def self.[](key : Input); end
  def self.[]=(i : Int32, value : Input); end
end"#;

fn query(source: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.index_source(LIB, Some(API), None);
    let uri = "file:///app/main.cr";
    let (before, after) = source.split_once('¦').unwrap();
    let position = json!({"line":1 + before.matches('\n').count(),
        "character":before.rsplit('\n').next().unwrap().encode_utf16().count()});
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")
        }}}),
    );
    let reply = server
        .request(json!({"id":1, "method":format!("textDocument/{feature}"),
        "params":{"textDocument":{"uri":uri}, "position":position}}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn check(body: &str, expected: Option<&str>) {
    let code = format!("def show(it¦em)\n  {body}\nend");
    let hover = query(&code, "hover");
    assert_eq!(
        hover["contents"]["value"],
        expected.map_or_else(|| "item : _".to_string(), |ty| format!("item : ~{ty}")),
        "{body}: {hover}"
    );
}

#[test]
fn a_typed_literal_identifies_an_earlier_receiver_even_inside_an_unrelated_branch() {
    let code = r#"module Api
  def self.wrap(item)
    kind = item.la¦bel
    if kind.is_a?(String)
      kind
    else
      process([item] of Input)
    end
  end
end"#;

    for calls in [
        "",
        "Api.wrap(false)",
        "Api.wrap(Api::Other.new)\nApi.wrap(unknown)",
    ] {
        let marked = format!("{code}\n{calls}");
        let target = query(&marked, "definition");
        assert_eq!(target.as_array().unwrap().len(), 1, "{target}");
        assert_eq!(target[0]["uri"], LIB);
        assert_eq!(target[0]["range"]["start"]["line"], 2);
        let hint = query(&marked.replace("item.la¦bel", "it¦em.label"), "hover");
        assert_eq!(hint["contents"]["value"], "item : ~Api::Input", "{hint}");
    }
}

#[test]
fn annotations_constrain_only_the_immediate_slot() {
    for body in [
        "[other, item] of Api::Input",
        "{item => 1} of Api::Input => Int32",
        "{:key => item} of Symbol => Api::Input",
        "record : Api::Input = item",
        "each { process([item] of Api::Input) }",
    ] {
        check(body, Some("Api::Input"));
    }
    check("[item] of Array(Api::Input)", Some("Array(Api::Input)"));
    for body in [
        "[item.label] of Api::Input",
        "[*item] of Api::Input",
        "[item]",
        "{item => item} of Api::Input => Api::Other",
        "[item] of Api::Other\n  Api.consume(item)",
        "each { |item| [item] of Api::Input }",
        "item = other if changed\n  [item] of Api::Input",
        "[item] of Api::Input if item.is_a?(Api::Input)",
        "return unless item.is_a?(Api::Input)\n  [item] of Api::Input",
        "# [item] of Api::Input\n  \"[item] of Api::Input\"",
        "{% if flag?(:x) %} [item] of Api::Input {% end %}",
    ] {
        check(body, None);
    }
}

#[test]
fn nested_calls_reuse_the_actual_slot_and_check_every_live_restriction() {
    for body in [
        "return process(Api.consume(item))",
        "Api.value = item",
        "Api[item]",
        "Api[0] = item",
        "process(Api.consume(value: item))",
        "if enabled; process(Api.consume(item)); end",
        "each { process(Api.consume(item)) }",
        "return if disabled\n  process(Api.consume(item))",
    ] {
        check(body, Some("Api::Input"));
    }
    for body in [
        "process(Api.consume(other))",
        "each { |item| process(Api.consume(item)) }",
        "item = other\n  process(Api.consume(item))",
        "process(Api.consume(item.label))",
        "process(Api.consume(item)) if item.is_a?(Api::Input)",
        "return unless item.is_a?(Api::Input)\n  process(Api.consume(item))",
        "Api.consume(item)\n  process([item] of Api::Other)",
    ] {
        check(body, None);
    }
}

#[test]
fn free_type_variables_in_the_body_do_not_denote_shadowed_constants() {
    for source in [
        "def show(it¦em, arg : T) forall T\n  [item] of T\nend",
        "class Store(T)\n  def show(it¦em)\n    [item] of Array(T)\n  end\nend",
    ] {
        let hint = query(&format!("class T; end\n{source}"), "hover");
        assert_eq!(hint["contents"]["value"], "item : _", "{hint}");
    }
}

#[test]
fn nil_defaults_keep_the_body_constraints_and_the_omitted_argument() {
    let defs = r#"class Row
  def initialize(@title : String?, @ready : Bool?); end
end
class Asset
  def bytes : Int32; end
end"#;
    for (params, body, expected) in [
        (
            "it¦em = nil",
            "Row.new(title: item, ready: nil)",
            "~String?",
        ),
        ("it¦em = nil", "Row.new(ready: item, title: nil)", "~Bool?"),
        ("it¦em = nil", "item.bytes if item", "~Asset?"),
        ("it¦em = nil", "if item; true; end", "_"),
        ("it¦em = nil", "item = other; item.bytes", "_"),
        ("it¦em = nil", "items.each { |item| item.bytes }", "_"),
        ("it¦em = false", "Row.new(ready: item, title: nil)", "Bool"),
    ] {
        for (calls, passed) in [
            ("", None),
            ("show()", None),
            ("show(false)", Some("Bool")),
            ("show(Asset.new)", Some("Asset")),
        ] {
            // Operations in the body outrank the callers. Callers complete
            // an input the body says nothing about, or extend its default.
            let expected = match (expected, passed) {
                ("_", Some(ty)) => format!("~{ty}?"),
                ("Bool", Some("Asset")) => "~(Asset | Bool)".to_owned(),
                _ => expected.to_owned(),
            };
            let source = format!("{defs}\ndef show({params})\n {body}\nend\n{calls}");
            assert_eq!(
                query(&source, "hover")["contents"]["value"],
                format!("item : {expected}"),
                "{source}"
            );
        }
    }
}

#[test]
fn typed_destinations_constrain_the_values_returned_by_short_circuit_operators() {
    for body in [
        "Api.consume(item || fallback)",
        "Api.consume(value: other || item)",
        "Api.consume(value: item || other || fallback)",
        "Api.consume(value: (item || fallback))",
        "Api.consume(other && item)",
        "row : Api::Input = item || fallback",
    ] {
        check(body, Some("Api::Input"));
    }
    for body in [
        "Api.consume(item && other)",
        "Api.consume(item.label || other)",
        "Api.consume((item || other).label)",
        "Api.consume(other || item.label)",
        "Api.consume(true || item)",
        "Api.consume(false && item)",
        "item = other; Api.consume(item || fallback)",
        "Api.consume(item || fallback) if item.is_a?(Api::Input)",
    ] {
        check(body, None);
    }
}

#[test]
fn non_nil_checks_allow_structural_operations_but_do_not_impose_typed_arguments() {
    for body in [
        "if item; item.drain; end",
        "item.drain unless item.nil?",
        "return unless item\n  item.drain",
        "item && item.drain",
        "if item; copy = item; copy.drain; end",
    ] {
        check(body, Some("Api::Input"));
    }
    for body in [
        "if item; Api.consume(item); end",
        "Api.consume(item) unless item.nil?",
        "if item.is_a?(Api::Input); item.drain; end",
        "item.drain if item.responds_to?(:drain)",
        "return unless item.responds_to?(:drain)\n  item.drain",
        "if item; item = other if changed; item.drain; end",
    ] {
        check(body, None);
    }
}

#[test]
fn an_unguarded_operation_can_require_a_more_specific_input_than_its_destination() {
    let lib = r#"class Base; end
class Child < Base
  def render; end
end
def store(value : Base?); end"#;
    for body in [
        "store(value: item); item.render",
        "item.render; store(item)",
        "item.render; consume([item] of Base)",
        "slot : Base = item; item.render",
    ] {
        for calls in ["", "show(nil)", "show(Base.new)"] {
            let src = format!("{lib}\ndef show(it¦em); {body}; end\n{calls}");
            let hint = query(&src, "hover");
            assert_eq!(hint["contents"]["value"], "item : ~Child", "{body}: {hint}");
            let jump = query(
                &src.replace("it¦em", "item").replace(".render", ".ren¦der"),
                "definition",
            );
            assert_eq!(jump.as_array().unwrap().len(), 1, "{body}: {jump}");
            assert_eq!(jump[0]["range"]["start"]["line"], 3);
        }
    }
    for body in [
        "store(item); item.render if item",
        "store(item); item.render unless item.nil?",
        "store(item); return unless item; item.render",
        "store(item); item = other; item.render",
        "store(item); each { |item| item.render }",
    ] {
        let src = format!("{lib}\ndef show(it¦em); {body}; end");
        let hint = query(&src, "hover");
        assert_eq!(hint["contents"]["value"], "item : ~Base?", "{body}: {hint}");
    }
    check("Api.consume(item); item.drain", Some("Api::Input"));
    check("slot : Api::Input? = item; item.drain", Some("Api::Input"));
    check(
        "slot : Api::Input? = item; item.drain if item",
        Some("Api::Input?"),
    );
    check("record : Api::Other = item; item.drain", Some("Api::Other"));
}

#[test]
fn independent_input_bounds_select_the_most_specific_known_restriction() {
    for body in [
        "use(item); save(item)",
        "save(item); use(item)",
        "consume([item] of Base); save(item)",
    ] {
        let src = format!(
            "class Base; end\nclass Child < Base; def run; end; end\ndef use(x : Base); end\ndef save(x : Child); end\ndef show(it¦em); {body}; end"
        );
        let result = query(&src, "hover");
        assert_eq!(
            result["contents"]["value"], "item : ~Child",
            "{body}: {result}"
        );
    }
    check("[item] of Array(String); [item] of Array(Int32)", None);
}

#[test]
fn overloads_constrain_an_input_to_their_nearest_shared_class() {
    let lib = r#"class Root; end
class Payload < Root; end
class Header < Payload; end
class Body < Payload; end
def write(value : Header); end
def write(value : Body); end"#;
    for calls in ["", "render(Header.new)", "render(false)"] {
        let source = format!("{lib}\ndef render(¦part); write(part); end\n{calls}");
        assert_eq!(
            query(&source, "hover")["contents"]["value"],
            "part : ~Payload"
        );
    }
    for more in [
        "class Other; end\ndef write(value : Other); end",
        "def write(value); end",
    ] {
        let source = format!("{lib}\n{more}\ndef render(¦part); write(part); end");
        assert_eq!(query(&source, "hover")["contents"]["value"], "part : _");
    }
}

#[test]
fn intersect_operations_with_available_argument_restrictions() {
    let lib = r#"class Needle
  def width; end
end
class Pattern; end
class Unrelated
  def width; end
end
def find(value : Needle); end
def find(value : Pattern); end"#;
    for calls in ["", "show(Pattern.new)", "show(Unrelated.new)"] {
        let source = format!("{lib}\ndef show(x); fi¦nd(x); x.width; end\n{calls}");
        let result = query(&source, "definition");
        assert_eq!(result.as_array().unwrap().len(), 1, "{result}");
        assert_eq!(result[0]["range"]["start"]["line"], 8);
        let named = format!("{lib}\ndef show(¦x); x.width; find(value: x); end\n{calls}");
        assert_eq!(query(&named, "hover")["contents"]["value"], "x : ~Needle");
    }
    for extra in [
        "class Pattern; def width; end; end",
        "def find(value); end",
        "def find(value : Unrelated); end",
    ] {
        let source = format!("{lib}\n{extra}\ndef show(¦x); find(x); x.width; end");
        assert_eq!(
            query(&source, "hover")["contents"]["value"],
            "x : _",
            "{extra}"
        );
    }
}
