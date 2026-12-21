use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///app.cr";

fn query(macros: &str, input: &str, call: &str, feature: &str) -> Value {
    let mut s = Server::default();
    s.index_source("file:///lib.cr", Some(macros), None);
    let text = format!("require \"./lib\"\n{input}\n{call}");
    let line = text.lines().count() - 1;
    let character = call.rfind('.').unwrap() + 2;
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri": URI, "text":text, "version":1
        }}}),
    );
    let reply = s
        .request(
            json!({"id":1,"method":format!("textDocument/{feature}"), "params":{
                "textDocument":{"uri":URI},"position":{"line":line,"character":character}
            }}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

#[test]
fn variadic_fields_pass_documentation_through_as_strings_and_comment_text() {
    let macros = r#"macro fields(*properties)
  {% for property in properties %}
    {% if property.doc != "" %}# {{property.doc_comment}}{% end %}
    def {{property.var.id}} : {{property.type}}; end
  {% end %}
end"#;
    let input = r#"class Page
  fields(
    # First line
    # 第二行
    title : String,
    count : Int32,
    # Other
    other : Bool
  )
end"#;
    let hover = |call| query(macros, input, call, "hover")["contents"]["value"].clone();
    assert_eq!(
        hover("Page.new.title"),
        "```crystal\ndef title : String\n```\n\nFirst line\n第二行"
    );
    assert_eq!(hover("Page.new.count"), "def count : Int32");
    assert_eq!(
        hover("Page.new.other"),
        "```crystal\ndef other : Bool\n```\n\nOther"
    );
}

#[test]
fn record_style_expansion_can_extend_the_static_index_without_moving_its_fields() {
    // Same documentation guard and block splice as the SDK record macro.
    let macros = r#"macro record(__name name, *properties, **kwargs)
  struct {{name.id}}
    {% for property in properties %}
      {% unless property.doc == "" %}# {{property.doc.gsub(/\n/, "\n# ").id}}{% end %}
      getter {{property.var.id}} : {{property.type}}
    {% end %}
    {{yield}}
    def copy_with; end
  end
end"#;
    let input = "record Page, title : String do\n  def original; end\nend";
    for (name, line, character) in [("copy_with", 1, 0), ("title", 1, 13), ("original", 2, 6)] {
        let result = query(macros, input, &format!("Page.new.{name}"), "definition");
        assert_eq!(result.as_array().unwrap().len(), 1, "{name}: {result}");
        assert_eq!(result[0]["uri"], URI);
        assert_eq!(
            result[0]["range"]["start"],
            json!({"line":line,"character":character}),
            "{name}"
        );
    }
}

#[test]
fn indexed_method_docs_are_available_to_reflection() {
    let input = r#"class Tasks
  # Export
  def run; end
  def internal; end
  macro finished
    {% for method in @type.methods %}
      {% if method.doc == "Export" %}
        def self.public_{{method.name}}; end
      {% end %}
    {% end %}
  end
end"#;
    assert_eq!(
        query("", input, "Tasks.public_run", "definition")[0]["uri"],
        URI
    );
    assert_eq!(
        query("", input, "Tasks.public_internal", "definition"),
        json!([])
    );
}

#[test]
fn equal_syntax_keeps_distinct_source_comments_during_iteration() {
    let macros = r#"macro expose(*args)
  {% collected = [] of Symbol %}
  {% for arg in args %}
    {% collected << arg %}
  {% end %}
  {% for arg in collected %}
    def self.{{ arg.doc.id }}_{{arg.id}}; end
  {% end %}
end"#;
    let input = r#"class Labels
  expose(
    # first
    :name,
    # second
    :name
  )
end"#;
    for call in ["Labels.first_name", "Labels.second_name"] {
        assert_eq!(
            query(macros, input, call, "definition")[0]["uri"],
            URI,
            "{call}"
        );
    }
}

#[test]
fn unknown_receivers_or_incomplete_arguments_abort_the_entire_expansion() {
    for (arg, expression) in [
        ("value : String", "arg.unknown.doc"),
        ("value : String", "arg.doc(1)"),
        ("value :", "arg.doc"),
    ] {
        let macros =
            format!("macro expose(arg)\n def self.early; end\n {{{{ {expression} }}}}\nend");
        let input = format!("class Page\n expose(\n # comment\n {arg}\n )\nend");
        assert_eq!(
            query(&macros, &input, "Page.early", "definition"),
            json!([]),
            "{expression}"
        );
    }
}

#[test]
fn local_macro_calls_do_not_also_create_core_accessors() {
    for name in ["getter", "property", "setter"] {
        let input = format!(
            "class Device\n  macro {name}(name)\n    def actual : Bool; true; end\n  end\n  {name} fake : String\nend"
        );
        let definition = |call| query("", &input, call, "definition");
        assert_eq!(
            definition("Device.new.actual")[0]["range"]["start"]["line"],
            5,
            "{name}"
        );
        assert_eq!(definition("Device.new.fake"), json!([]), "{name}");
        assert_eq!(definition("Device.new.fake = 1"), json!([]), "{name}");
    }
}

#[test]
fn local_record_macros_do_not_also_create_structs() {
    let input = "class Registry\n  macro record(name, field)\n    def actual : Bool; true; end\n  end\n  record Phantom, label\nend";
    assert_eq!(
        query("", input, "Registry.new.actual", "definition")[0]["range"]["start"]["line"],
        5
    );
    assert_eq!(
        query("", input, "Registry::Phantom.new", "definition"),
        json!([])
    );
}

#[test]
fn local_macros_only_shadow_matching_calls_after_their_declaration() {
    let input = r#"class Device
  getter before : Bool = true
  macro getter(a, b)
    def actual : Bool; true; end
  end
  getter after : Bool = true
end"#;
    for (name, line) in [("before", 2), ("after", 6)] {
        let target = query("", input, &format!("Device.new.{name}"), "definition");
        assert_eq!(
            target[0]["range"]["start"]["line"], line,
            "{name}: {target}"
        );
    }
}

#[test]
fn required_macros_replace_conflicting_static_declarations() {
    for (declaration, invocation, phantom) in [
        ("getter(name)", "getter fake : String", "Device.new.fake"),
        (
            "property(name)",
            "property fake : String",
            "Device.new.fake = 1",
        ),
        (
            "record(name, field)",
            "record Phantom, value",
            "Device::Phantom.new",
        ),
    ] {
        let macros =
            format!("class Device\n macro {declaration}\n def actual : Bool; true; end\n end\nend");
        let input = format!("class Device\n {invocation}\nend");
        let definition = |call| query(&macros, &input, call, "definition");
        assert_eq!(
            definition("Device.new.actual")[0]["range"]["start"]["line"],
            2,
            "{declaration}"
        );
        assert_eq!(definition(phantom), json!([]), "{declaration}");
    }
}

#[test]
fn expansion_evidence_distinguishes_empty_unmatched_and_retyped_calls() {
    let input = "class Device\n getter fake : String\n getter keep : String, other : Bool\nend";
    let empty = "class Device\n macro getter(name)\n end\nend";
    let definition = |name| query(empty, input, name, "definition");
    assert_eq!(definition("Device.new.fake"), json!([]));
    assert_eq!(
        definition("Device.new.keep")[0]["range"]["start"]["line"],
        3
    );
    let retyped =
        "class Device\n macro getter(name)\n def {{name.var.id}} : Bool; true; end\n end\nend";
    let hover = query(retyped, input, "Device.new.fake", "hover");
    assert_eq!(hover["contents"]["value"], "def fake : Bool", "{hover}");
}

#[test]
fn a_matching_generated_type_does_not_confirm_its_members() {
    let macros = r#"class Device
  macro record(name, field)
    struct {{name.id}}
      def actual : Bool; true; end
    end
  end
end"#;
    let input = "class Device\n record Packet, fake : String\nend";
    let definition = |call| query(macros, input, call, "definition");
    assert_eq!(definition("Device::Packet.new.actual")[0]["uri"], URI);
    assert_eq!(definition("Device::Packet.new.fake"), json!([]));
}

#[test]
fn a_yielded_declaration_is_indexed_only_when_the_block_is_spliced() {
    let input = "record Page, title : String do\n def original; end\nend";
    for (body, count) in [("{{yield}}", 1), ("", 0)] {
        let macros = format!("macro record(name, field)\nstruct {{{{name.id}}}}\n{body}\nend\nend");
        let defs = query(&macros, input, "Page.new.original", "definition");
        assert_eq!(defs.as_array().unwrap().len(), count, "{body}");
    }
}

#[test]
fn implicit_lazy_storage_survives_conditional_initialization() {
    let macros = r#"class Device
  macro getter(name, &block)
    def {{name.id}}
      if @{{name.id}}.nil?
        @{{name.id}} = {{yield}}
      end
      @{{name.id}}
    end
  end
end"#;
    let input =
        "class Device\n getter(items) { {} of String => Bool }\n def stored; @items; end\nend";
    let hover = query(macros, input, "Device.new.stored", "hover");
    assert_eq!(
        hover["contents"]["value"],
        "def stored : Hash(String, Bool)?"
    );
}
