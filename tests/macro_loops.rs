//! Macro-generated declarations must work from a closed dependency. All
//! returned locations must still be valid positions in the original file.
use microlite::{IndexExt, Server, SpanExt, document::Document, index::Index, parser};
use serde_json::{Value, json};

const LIB: &str = "file:///app/client.cr";
const MAIN: &str = "file:///app/main.cr";
const CLIENT: &str = r#"module Wire
  class Reply
    def status : Int32; 200; end
  end
  class Client
    {% for verb in %w(read send) %}
      # Executes a {{verb.id.upcase}} request.
      def self.{{verb.id}}(url : String) : Reply
        new.{{verb.id}}(url)
      end
      def {{verb.id}}(path : String) : Reply
        process {{verb.upcase}}, path
      end
      def {{verb.id}}(path : String)
        yield {{verb}}
      end
    {% end %}
  end
end"#;

fn request(source: &str, marked: &str, method: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":source}}));
    let (left, right) = marked.split_once('¦').unwrap();
    let text = format!("require \"./client\"\n{left}{right}");
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":MAIN,"text":text,"version":1}
    }}));
    server.request(json!({"id":2,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":MAIN},"position":{"line":1,"character":left.encode_utf16().count()},
        "newName":"changed"
    }})).unwrap()
}

fn index(text: &str) -> Index {
    Index::collect(&Document::new(&mut parser(), text.into(), 1))
}

#[test]
fn generated_overloads_resolve_to_the_matching_template_and_keep_types_and_docs() {
    for (call, line, token) in [
        ("Wire::Client.re¦ad(\"x\")", 7, "{{verb.id}}"),
        ("Wire::Client.new.se¦nd(\"x\")", 10, "{{verb.id}}"),
        ("Wire::Client.new.se¦nd(\"x\") { |x| x }", 13, "{{verb.id}}"),
        ("Wire::Client.read(\"x\").st¦atus", 2, "status"),
    ] {
        let text = CLIENT.lines().nth(line).unwrap();
        let start = text.find(token).unwrap();
        assert_eq!(
            request(CLIENT, call, "definition")["result"],
            json!([{"uri":LIB,"range":{"start":{"line":line,"character":start},
                "end":{"line":line,"character":start + token.len()}}}]),
            "{call}"
        );
    }
    let reply = request(CLIENT, "Wire::Client.se¦", "completion");
    let item = reply["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "send")
        .unwrap();
    assert_eq!(item["detail"], "Wire::Client.send(url : String) : Reply");
    assert_eq!(item["documentation"]["value"], "Executes a SEND request.");
    assert_eq!(
        request(CLIENT, "Wire::Client.se¦nd(\"/\")", "rename")["error"]["code"],
        -32803
    );
    assert_eq!(
        index(CLIENT).symbols()[0]["children"][1]["children"],
        json!([])
    );
}

#[test]
fn literal_values_and_optional_indices_form_distinct_members() {
    let text = r#"class Row
  {% for stem in %i(head tail) %}
    def {{stem.id}}?; true; end
  {% end %}
  {% for n in [1, 12] %}
    private def v{{ n }}!; {{n}}; end
  {% end %}
  {% for type, i in [String, Bool] %}
    def item_{{i}}(value : {{type}}) : {{type}}
      value
    end
  {% end %}
end"#;
    let idx = index(text);
    let names: Vec<_> = idx.declarations.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(
        names,
        ["Row", "head?", "tail?", "v1!", "v12!", "item_0", "item_1"]
    );
    assert!(idx.declarations[3].private);
    assert_eq!(idx.declarations[6].parameters[0].label, "value : Bool");
    assert_eq!(
        idx.declarations[6].signature,
        "def item_1(value : Bool) : Bool"
    );
}

#[test]
fn source_offsets_survive_unicode_multiline_input_and_different_expansion_lengths() {
    let text = "{% for name in %w(x longer) %}\r\n  '💎'; def get_{{name.id}}?; true; end; def put_{{name.id}}!; end\r\n{% end %}";
    let idx = index(text);
    assert_eq!(idx.declarations.len(), 4);
    for d in &idx.declarations {
        let token = if d.name.starts_with("put") {
            "put_{{name.id}}!"
        } else {
            "get_{{name.id}}?"
        };
        let line = text.lines().nth(1).unwrap();
        let start = line[..line.find(token).unwrap()].encode_utf16().count();
        assert_eq!(
            d.selection.json(),
            json!({"start":{"line":1,"character":start},
            "end":{"line":1,"character":start+token.len()}})
        );
    }
}

#[test]
fn unsupported_inputs_or_templates_never_invent_members_or_imports() {
    for text in [
        "{% for x in names %}def {{x.id}}; end{% end %}",
        "{% for x in [:one, other] %}def {{x.id}}; end{% end %}",
        "{% for x in %w(a b) %}def {{x.run}}; end{% end %}",
        "{% for x in %w(a b) %}def {{x.id}}; {% end %}",
        "{% for x in %w(a b) %}{% if flag?(:unix) %}def {{x.id}}; end{% end %}{% end %}",
        "{% for x in %w(a b) %}require \"./{{x.id}}\"{% end %}",
    ] {
        let idx = index(text);
        assert!(
            idx.declarations.is_empty() && idx.requires.is_empty(),
            "{text}"
        );
    }
}

#[test]
fn literal_tables_are_not_truncated_by_row_count() {
    let huge = format!(
        "{{% for x in %w({}) %}}def {{{{x.id}}}}; end{{% end %}}",
        (0..1024).map(|i| format!("name{i} ")).collect::<String>()
    );
    let idx = index(&huge);
    assert_eq!(idx.declarations.len(), 1024);
    assert_eq!(idx.declarations.last().unwrap().name, "name1023");
}

#[test]
fn literal_tables_and_local_transforms_keep_each_iterations_types() {
    let source = r#"module Reports
  {% for verb, type in {first_page: Front, last_page: Back} %}
    {% label = verb.id.camelcase %}
    # Fetches {{label}}.
    def self.{{verb.id}}(data : {{type}}) : {{type}}
      data
    end
  {% end %}
  {% for name, type, i in {"high" => UInt32, "low" => UInt16} %}
    def {{name.id}}_{{i}} : {{type}}; end
  {% end %}
end"#;
    let idx = index(source);
    let items: Vec<_> = idx
        .declarations
        .iter()
        .skip(1)
        .map(|d| d.signature.as_str())
        .collect();
    assert_eq!(
        items,
        [
            "def self.first_page(data : Front) : Front",
            "def self.last_page(data : Back) : Back",
            "def high_0 : UInt32",
            "def low_1 : UInt16"
        ]
    );
    assert_eq!(
        idx.declarations[1].documentation.as_deref(),
        Some("Fetches FirstPage.")
    );
    assert_eq!(
        idx.declarations[2].documentation.as_deref(),
        Some("Fetches LastPage.")
    );
    for statement in [
        "{% name = run(\"build\") %}",
        "{% name = verb; other = 5 %}",
        "{% verb = verb.id %}",
    ] {
        let text =
            format!("{{% for verb in %w(x y) %}}{statement}def {{{{verb.id}}}}; end{{% end %}}");
        assert!(index(&text).declarations.is_empty());
    }
}
