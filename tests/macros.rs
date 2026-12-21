use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"module Render
  class Item
    def show : String; ""; end
  end
  class Input
    getter env : Render
    getter object : Item?
    def object!
      if (obj = object).nil?
        raise "missing"
      else
        obj
      end
    end
    def [](key : String) : Item; Item.new; end
  end
  def enabled? : Bool; true; end

  macro wrap(tag)
    %hidden = 42
    {% if tag %}
      conditional = true
    {% end %}
    %fn = ->(input : Render::Input) do
      env = input.env
      begin
        {{ yield }}
      end
    end
  end

  macro pick(other, value); {{ value }}; end
  macro fetch_item(input); {{ input }}.object!; end
  macro build(type); {{ type }}.new; end
  macro value(&block); {{ block.body }}; end
  macro inspect_node(input); {{ input.object! }}; end
  macro conditional(input)
    {% if input %}
      {{ input }}.object!
    {% end %}
  end
  macro dynamic_method(input, name); {{ input }}.{{ name.id }}; end
  macro more_than_one(input); {{ input }}.object!; nil; end

  # Apply to an item.
  macro apply(name = nil, &block)
    Render.wrap({{ name }}) do
      item = input.object!
      {{ block.body }}
    end
  end

  macro loop_back(&block)
    Render.loop_back do
      {{ yield }}
    end
  end
end
alias R = Render
"#;

fn query(method: &str, marked: &str) -> Value {
    let mut server = Server::default();
    server.index_source("file:///render.cr", Some(LIB), None);
    let uri = "file:///main.cr";
    let text = format!("require \"./render\"\n{marked}\n");
    let (before, after) = text.split_once('¦').unwrap();
    let position = json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()});
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
        "uri":uri,"version":1,"text":format!("{before}{after}")}}}),
    );
    let reply = server
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri},"position": position}}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

#[test]
fn macro_calls_have_docs_signature_help_and_source_locations_through_aliases() {
    let call = "R.ap¦ply(:price) do\n  item.show\nend";
    assert_eq!(query("definition", call)[0]["uri"], "file:///render.cr");
    let hover = query("hover", call);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Apply to an item.")
    );
    let items = query("completion", "R.ap¦");
    assert_eq!(items[0]["label"], "apply");
    assert_eq!(items[0]["documentation"]["value"], "Apply to an item.");
    let help = query("signatureHelp", "R.apply(¦) do\n  item.show\nend");
    assert_eq!(
        help["signatures"][0]["label"],
        "macro apply(name = nil, &block)"
    );
}

#[test]
fn forwarded_block_locals_link_to_the_actual_macro_source_and_drive_dispatch() {
    for (expr, ty, decl) in [
        ("in¦put", "input : Render::Input", "input : Render::Input"),
        ("e¦nv", "env : Render", "env = input.env"),
        ("ite¦m", "item : Render::Item", "item = input.object!"),
        ("item.sh¦ow", "def show : String", "show : String"),
        ("env.ena¦bled?", "def enabled? : Bool", "enabled? : Bool"),
        (
            "val = input[\"x\"]\n  val.sh¦ow",
            "def show : String",
            "show : String",
        ),
        (
            "nested do\n    item.sh¦ow\n  end",
            "def show : String",
            "show : String",
        ),
    ] {
        let code = format!("R.apply(:price) do\n  {expr}\nend");
        assert_eq!(query("hover", &code)["contents"]["value"], ty, "{expr}");
        let location = query("definition", &code);
        let (line, text) = LIB
            .lines()
            .enumerate()
            .find(|(_, s)| s.contains(decl))
            .unwrap();
        assert_eq!(location[0]["uri"], "file:///render.cr", "{expr}");
        assert_eq!(
            location[0]["range"]["start"],
            json!({"line":line,"character":text.find(decl).unwrap()}),
            "{expr}"
        );
    }
    for (expr, label) in [
        ("in¦", "input"),
        ("item.¦", "show"),
        ("input[\"k\"].sh¦", "show"),
    ] {
        let items = query("completion", &format!("R.apply do\n  {expr}\nend"));
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == label),
            "{expr} {items}"
        );
    }
}

#[test]
fn macro_bindings_are_lexical_and_do_not_escape_or_expand_recursively() {
    for code in [
        "R.apply { item }\nit¦em",
        "R.wrap(1) { it¦em }",
        "R.loop_back { in¦put }",
        "R.apply { hidd¦en }",
        "R.apply { cond¦itional }",
        "R.apply { unrelated.it¦em }",
        "Other.apply { it¦em }",
        "R.apply { |item| item.sh¦ow }",
    ] {
        assert_eq!(query("definition", code), json!([]), "{code}");
    }
    let shadowed = "R.apply do\n  item = 1\n  it¦em\nend";
    assert_eq!(
        query("hover", shadowed)["contents"]["value"],
        "item : Int32"
    );
    assert_eq!(query("definition", shadowed)[0]["uri"], "file:///main.cr");
}

#[test]
fn a_macro_can_name_a_type_from_a_literal_argument_in_an_aliased_namespace() {
    let source = r#"module Shapes
  module Nodes
    macro node(name, *props)
      class {{ name.id }} < Base
        {% for p in props %}
          property {{p.var}} : {{p.type}}
        {% end %}
      end
    end
    node List, items : Array(String)
    macro other(name)
      class Prefix{{name.id}}
      end
    end
    other Unknown
  end
end
alias S = Shapes
class S::Parser
  def parse : Nodes::Li¦st; end
end"#;
    let target = query("definition", source);
    assert_eq!(
        target[0]["range"]["start"],
        json!({"line":10,"character":9})
    );
    assert_eq!(query("hover", source)["contents"]["value"], "class List");
    let full = source.replace("Nodes::Li¦st", "S::Nodes::Li¦st");
    assert_eq!(query("definition", &full), target);
    let names = query("completion", &full.replace("Li¦st", "¦"));
    assert!(
        names
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "List")
    );
    assert!(
        !names
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "Unknown")
    );
}

#[test]
fn implicit_macros_follow_instance_scope_includes_and_shadowing() {
    let test = |body: &str| {
        format!(
            r#"module Helpers
  macro from_mixin(x)
    {{{{ x }}}}
  end
end
class Base
  macro inherited_value(x)
    {{{{ x }}}}
  end
  macro shadowed(x)
    {{{{ x }}}}
  end
end
class Test < Base
  include Helpers
  include Render
  def shadowed(x); "method"; end
  def local(x); "other"; end
  macro local(x)
    {{{{ x }}}}
  end
  def run
    {body}
  end
end"#
        )
    };
    for (expr, expected) in [
        ("wrap(1) do\n in¦put\nend", "input : Render::Input"),
        ("lo¦cal(1)", "macro local(x)"),
        ("lo¦cal(1, 2)", "def local(x) : String"),
        ("from_mi¦xin(1)", "macro from_mixin(x)"),
        ("inheri¦ted_value(1)", "macro inherited_value(x)"),
        ("shad¦owed(1)", "def shadowed(x) : String"),
        ("self.lo¦cal(1)", "def local(x) : String"),
    ] {
        assert_eq!(
            query("hover", &test(expr))["contents"]["value"],
            expected,
            "{expr}"
        );
    }
    for expr in ["Test.new.from_mi¦xin(1)", "::lo¦cal(1)"] {
        assert_eq!(query("definition", &test(expr)), json!([]), "{expr}");
    }
    for (expr, expected) in [
        ("loc¦", "macro local(x)"),
        ("from_mi¦", "macro from_mixin(x)"),
        ("inheri¦", "macro inherited_value(x)"),
    ] {
        let items = query("completion", &test(expr));
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["detail"] == expected),
            "{expr} {items}"
        );
    }
    let items = query("completion", &test("Test.new.¦"));
    assert!(
        !items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "from_mixin")
    );
}

#[test]
fn expression_macros_feed_chains_in_uncalled_code_across_files() {
    let code = |s: &str| format!("def preview(input : Render::Input)\n  {s}\nend");
    for expr in [
        "item = R.pick(other: 0, value: input.object!)\n  item.sh¦ow",
        "item = R.fetch_item(input)\n  item.sh¦ow",
        "R.fetch_item(input).sh¦ow",
        "R.dynamic_method(input, :object!).sh¦ow",
        "R.conditional(input).sh¦ow",
        "R.build(Render::Item).sh¦ow",
        "R.value { input.object! }.sh¦ow",
    ] {
        let source = code(expr);
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            "def show : String",
            "{expr}"
        );
        let target = query("definition", &source);
        assert_eq!(target[0]["uri"], "file:///render.cr", "{expr}");
        assert_eq!(target[0]["range"]["start"]["line"], 2, "{expr}");
    }
    let items = query("completion", &code("R.fetch_item(input).¦"));
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "show"),
        "{items}"
    );
    for expr in [
        "R.pick(input.object!).sh¦ow",
        "R.pick(*values).sh¦ow",
        "R.fetch_item(input, 2).sh¦ow",
        "R.inspect_node(input).sh¦ow",
        "R.more_than_one(input).sh¦ow",
        "R.value.sh¦ow",
    ] {
        assert_eq!(query("definition", &code(expr)), json!([]), "{expr}");
    }
}

#[test]
fn generated_type_navigation_uses_the_bound_macro_parameter() {
    for (params, call) in [
        ("name, base", "declare(base: Reference, name: Widget)"),
        ("base, name", "declare Reference, Widget"),
        ("base, *, type name", "declare Reference, type: Widget"),
    ] {
        let src = format!(
            "macro declare({params})\n class {{{{name.id}}}} <\t{{{{base.id}}}}\n end\nend\n{call}\nWid¦get.new"
        );
        let target = query("definition", &src);
        assert_eq!(
            target[0]["range"]["start"],
            json!({"line":5,"character":call.find("Widget").unwrap()}),
            "{call}: {target}"
        );
    }
}

#[test]
fn inapplicable_macros_cannot_declare_types() {
    let src = "macro declare(name, base)\n class {{name.id}} < {{base.id}}\n end\nend\ndeclare Widget\nWid¦get.new";
    assert_eq!(query("definition", src), json!([]));
}
