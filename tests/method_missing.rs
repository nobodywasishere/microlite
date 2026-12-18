//! Exercise the same dynamic call through navigation and type inference.
use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///app/main.cr";
const LIB_URI: &str = "file:///app/proxy.cr";
const LIB: &str = r#"class Row
  def title : String; "title"; end
end
class Store
  def fetch(id : Int32) : Row; Row.new; end
  def fetch(id : String) : Bool; false; end
  def find(*, id : Int32) : Row; Row.new; end
  def fetch(id : Int32, &) : Bool; yield; true; end
end
class Proxy
  def initialize(@store : Store); end
  macro method_missing(call)
    @store.{{call}}
  end
end
class Child < Proxy
end
"#;

fn open(s: &mut Server, uri: &str, text: &str) {
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
}

fn query(s: &mut Server, method: &str, marked: &str) -> Value {
    let (prefix, _) = marked.split_once('¦').unwrap();
    let response = s.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":URI},
        "position":{"line":prefix.matches('\n').count(),"character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()},
        "range":{"start":{"line":0,"character":0},"end":{"line":marked.lines().count(),"character":0}}
    }})).unwrap();
    if method == "prepareRename" {
        return response["error"]["code"].clone();
    }
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

fn run(lib: &str, method: &str, expr: &str) -> Value {
    let mut s = Server::default();
    open(&mut s, LIB_URI, lib);
    let code = format!("require \"./proxy\"\n{expr}\n");
    open(&mut s, URI, &code.replace('¦', ""));
    query(&mut s, method, &code)
}

fn assert_type(lib: &str, expr: &str, ty: &str) {
    let hover = run(lib, "hover", &format!("result = {expr}\nres¦ult"));
    assert_eq!(
        hover["contents"]["value"],
        format!("result : {ty}"),
        "{expr}: {hover}"
    );
}

#[test]
fn infers_delegated_overloads_in_the_receivers_scope() {
    for (expr, ty) in [
        ("Proxy.new(Store.new).fetch(1)", "Row"),
        ("Proxy.new(Store.new).fetch(\"x\")", "Bool"),
        ("Child.new(Store.new).find(id: 10)", "Row"),
        ("Proxy.new(Store.new).fetch(1) { 2 }", "Bool"),
    ] {
        assert_type(LIB, expr, ty);
    }
    let target = run(
        LIB,
        "definition",
        "def preview(proxy : Proxy, id : Int32)\n  proxy.fetch(id).ti¦tle\nend",
    );
    assert_eq!(target[0]["uri"], LIB_URI, "{target}");
    assert_eq!(target[0]["range"]["start"]["line"], 1);
}

#[test]
fn a_dynamic_call_navigates_to_the_hook_without_becoming_a_static_method() {
    let expr = "Proxy.new(Store.new).fet¦ch(1)";
    let target = run(LIB, "definition", expr);
    assert_eq!(target[0]["range"]["start"]["line"], 11, "{target}");
    assert!(
        run(LIB, "hover", expr)["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("method_missing(call)")
    );
    assert_eq!(run(LIB, "prepareRename", expr), -32803);
    assert!(!run(LIB, "inlayHint", expr).to_string().contains("call:"));
}

#[test]
fn macro_can_inspect_arguments_but_only_gets_placeholder_expressions() {
    let lib = r#"module Router
  macro method_missing(call)
    {% if call.name == "echo" && call.args.size == 1 && call.args.first.id == "_arg0" %}
      {{call.args.first}}
    {% elsif call.name == "named" && call.named_args.first.name == "value" %}
      {{call.named_args.first.value}}
    {% elsif call.block %}
      true
    {% else %}
      {% raise "unsupported" %}
    {% end %}
  end
end
class Proxy
  include Router
end"#;
    assert_type(lib, "Proxy.new.echo(42)", "Int32");
    assert_type(lib, "Proxy.new.named(value: \"ok\")", "String");
    assert_type(lib, "Proxy.new.invoke { |x| x }", "Bool");
    assert_eq!(run(lib, "definition", "Proxy.new.unk¦nown"), json!([]));
}

#[test]
fn the_hook_may_define_a_single_matching_method() {
    let lib = r#"class Proxy
  macro method_missing(call)
    def {{call.name.id}}(value)
      value
    end
  end
end"#;
    assert_type(lib, "Proxy.new.echo(42)", "Int32");
    assert_eq!(run(lib, "definition", "Proxy.new.ec¦ho()"), json!([]));
    let wrong = lib.replace("{{call.name.id}}", "different");
    assert_eq!(run(&wrong, "definition", "Proxy.new.ec¦ho(1)"), json!([]));
    let extra = lib.replace("value\n    end", "value\n    end\n    def other; end");
    assert_eq!(run(&extra, "definition", "Proxy.new.ec¦ho(1)"), json!([]));
}

#[test]
fn ordinary_lookup_has_priority_and_the_fallback_is_instance_only() {
    let lib = r#"def plain; 5; end
class Proxy
  def real; 1; end
  private def hidden; 1; end
  macro method_missing(call)
    false
  end
  def preview
    a = plain
    b = dynamic
    b
  end
end"#;
    assert_type(lib, "Proxy.new.real", "Int32");
    for expr in [
        "Proxy.unk¦nown",
        "Proxy.new.hid¦den",
        "Proxy.new.initi¦alize",
        "mis¦sing",
        "Proxy.new.bad¦ly(",
    ] {
        assert_eq!(run(lib, "definition", expr), json!([]), "{expr}");
    }
    let here = |s: &str| run("", "hover", &lib.replace("    b\n", s));
    assert_eq!(here("    ¦a\n")["contents"]["value"], "a : Int32");
    assert_eq!(here("    ¦b\n")["contents"]["value"], "b : Bool");
}

#[test]
fn nested_forwarding_and_edits_are_bounded_and_do_not_capture_callers() {
    let lib = r#"class Object
  macro forward_missing_to(delegate)
    macro method_missing(call)
      {{delegate}}.\{{call}}
    end
  end
end
class Proxy
  def initialize(@store : Store); end
  forward_missing_to @store
end
class Store
  def fetch(x : Int32) : Bool; false; end
end"#;
    let mut s = Server::default();
    let code = "require \"./proxy\"\nresult = Proxy.new(Store.new).fetch(1)\nres¦ult\n";
    open(&mut s, LIB_URI, lib);
    open(&mut s, URI, &code.replace('¦', ""));
    assert_eq!(
        query(&mut s, "hover", code)["contents"]["value"],
        "result : Bool"
    );
    let changed = lib.replace("Bool; false", "Int32; 42");
    s.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":LIB_URI,"version":2},"contentChanges":[{"text":changed}]}}));
    assert_eq!(
        query(&mut s, "hover", code)["contents"]["value"],
        "result : Int32"
    );
    for body in ["self.{{call}}", "secret", "broken("] {
        let lib = LIB.replace("@store.{{call}}", body);
        let code = "secret = 42\nresult = Proxy.new(Store.new).fetch(1)\nres¦ult";
        assert_eq!(
            run(&lib, "hover", code)["contents"]["value"],
            "result : _",
            "{body}"
        );
    }
}

#[test]
fn union_arms_resolve_independently_with_missing_information_preserved() {
    let lib = format!(
        "{LIB}\nclass Other\n  def fetch(id : Int32) : String; \"\"; end\nend\nclass Empty; end"
    );
    let code = |ty: &str, expr: &str| {
        format!("def preview(proxy : Proxy | {ty})\n  result = proxy.fetch(1)\n  {expr}\nend")
    };
    let hover = run(&lib, "hover", &code("Other", "res¦ult"));
    let value = hover["contents"]["value"].as_str().unwrap();
    assert!(value.contains("Row") && value.contains("String"), "{value}");
    let targets = run(&lib, "definition", &code("Other", "proxy.fet¦ch(1)"));
    assert_eq!(targets.as_array().unwrap().len(), 2, "{targets}");
    let hover = run(&lib, "hover", &code("Empty", "res¦ult"));
    let value = hover["contents"]["value"].as_str().unwrap();
    assert_eq!(value, "result : ~Row");
    assert_eq!(
        run(&lib, "definition", &code("Empty", "proxy.fet¦ch(1)")),
        json!([])
    );
}

#[test]
fn generic_receivers_use_their_own_hook_and_skip_invalid_signatures() {
    let lib = r#"class Box(T)
  macro method_missing(call)
    {{call.args.first}}
  end
end"#;
    assert_type(lib, "Box(String).new.wrap(42)", "Int32");
    let invalid = lib.replace("method_missing(call)", "method_missing(call, unused = nil)");
    assert_eq!(
        run(&invalid, "definition", "Box(String).new.wr¦ap(42)"),
        json!([])
    );
}

#[test]
fn a_same_name_method_has_priority_only_for_matching_calls() {
    let lib = r#"class Proxy
  def fetch(id : String) : Bool; false; end
  def fetch(*, key : String) : Bool; false; end
  macro method_missing(call)
    42
  end
end"#;
    for expr in [
        "fetch()",
        "fetch(1)",
        "fetch(\"a\") { 42 }",
        "fetch(other: \"id\")",
    ] {
        assert_type(lib, &format!("Proxy.new.{expr}"), "Int32");
        let def = run(lib, "definition", &format!("Proxy.new.¦{expr}"));
        assert_eq!(def[0]["range"]["start"]["line"], 3, "{expr}: {def}");
    }
    for expr in ["fetch(\"a\")", "fetch(key: \"a\")"] {
        assert_type(lib, &format!("Proxy.new.{expr}"), "Bool");
    }
    let incompatible = r#"class Proxy
  macro method_missing(call)
    def {{call.name.id}}(value : String)
      value
    end
  end
end"#;
    assert_eq!(
        run(incompatible, "definition", "Proxy.new.ec¦ho(1)"),
        json!([])
    );
}

#[test]
fn a_child_method_can_shadow_an_inherited_macro() {
    let lib = format!("{LIB}\nclass Child\n  def method_missing(call); end\nend");
    assert_eq!(
        run(&lib, "definition", "Child.new(Store.new).fet¦ch(1)"),
        json!([])
    );
}

#[test]
fn reflection_sees_macro_ids_and_the_original_source_location() {
    let lib = r#"class Proxy
  macro method_missing(call)
    {% if call.filename == "/app/main.cr" && call.line_number == 2 && call.column_number == 15 && call.args.first.is_a?(MacroId) && call.named_args.first.value.is_a?(MacroId) %}
      {{call.named_args.first.value}}
    {% end %}
  end
end"#;
    // Column numbers in Crystal are one-based character offsets, even with
    // multibyte characters before the receiver on this line.
    let code = "éé = 1; res = Proxy.new.dynamic(1, item: true)\nre¦s";
    let result = run(lib, "hover", code);
    assert_eq!(result["contents"]["value"], "res : Bool", "{result}");
    assert_eq!(
        run(lib, "hover", &format!("\n{code}"))["contents"]["value"],
        "res : _"
    );
}

#[test]
fn the_forwarded_block_exposes_a_yield_of_synthetic_arguments() {
    let lib = r#"class Proxy
  macro method_missing(call)
    {% if call.block && call.block.args.size == 2 && call.block.body.is_a?(Yield) %}
      true
    {% end %}
  end
end"#;
    assert_type(lib, "Proxy.new.each { |left, right| left }", "Bool");
    assert_eq!(
        run(lib, "definition", "Proxy.new.ea¦ch { |item| item }"),
        json!([])
    );
}

#[test]
fn unions_inside_a_generic_argument_do_not_hide_incompatible_overloads() {
    let lib = r#"class Proxy
  def real(value : Int32) : String; ""; end
  macro method_missing(call)
    false
  end
end
def names : Array(String?); end
def items : Array(String | Bool); end"#;
    assert_type(lib, "Proxy.new.real(1)", "String");
    assert_type(lib, "Proxy.new.real(names)", "Bool");
    assert_type(lib, "Proxy.new.real(items)", "Bool");
}
