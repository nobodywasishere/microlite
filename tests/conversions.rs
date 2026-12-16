use serde_json::json;
use uvite::{Server, document::Document, index::Index, parser};

// Smaller version of the numeric template in Crystal's primitives.cr.
const TEMPLATE: &str = r#"{% begin %}
  {% nums = %w(Int32 UInt8 Float32 Float64) %}
  {% for num in nums %}
    struct {{num.id}}
      {% for name, type in {
        to_i: Int32, to_u8: UInt8, to_f32: Float32,
      } %}
        # Returns `self` converted to `{{type}}`.
        @[::Primitive(:convert)]
        @[Raises]
        def {{name.id}} : {{type}}
        end

        # Returns `self` converted to `{{type}}`.
        @[::Primitive(:unchecked_convert)]
        def {{name.id}}! : {{type}}
        end
      {% end %}
    end
  {% end %}
{% end %}"#;

#[test]
fn checked_and_unchecked_conversions_use_the_source_table() {
    let doc = Document::new(&mut parser(), TEMPLATE.into(), 1);
    let index = Index::collect(&doc);
    assert_eq!(index.declarations.len(), 4 * 3 * 2);
    assert_eq!(index.symbols(), json!([]));
    let mut server = Server::default();
    let file = "file:///sdk/other.cr";
    let uri = "file:///app/main.cr";
    server.request(json!({"method":"uvite/stdlib","params":{"uri":file,"rootUri":"file:///sdk","text":TEMPLATE}}));
    let text = "x = 1.0.to_i\ny = x.to_f32!\nz = y.to_u8\nx\ny\nz\n1.0.to_f64\n1_i64.to_i\nrequire \"other\"\n";
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"text":text,"version":1}
    }}));
    let mut query = |method: &str, line: usize, character: usize| {
        server
            .request(
                json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                    "textDocument":{"uri":uri},"position":{"line":line,"character":character}
                }}),
            )
            .unwrap()["result"]
            .clone()
    };
    for (line, expected) in [(3, "x : Int32"), (4, "y : Float32"), (5, "z : UInt8")] {
        assert_eq!(query("hover", line, 0)["contents"]["value"], expected);
    }
    for (line, key) in [(0, "to_i"), (1, "to_f32"), (2, "to_u8")] {
        let start = TEMPLATE.lines().nth(5).unwrap().find(key).unwrap();
        assert_eq!(
            query("definition", line, 8),
            json!([{"uri":file,"range":{
                "start":{"line":5,"character":start},"end":{"line":5,"character":start+key.len()}
            }}])
        );
    }
    for line in [6, 7] {
        assert_eq!(query("definition", line, 7), json!([]));
    }
}

#[test]
fn unrelated_and_dynamic_macros_do_not_create_numeric_methods() {
    for text in [
        TEMPLATE.replace("::Primitive", "Other"),
        TEMPLATE.replace(":unchecked_convert", ":other"),
        TEMPLATE.replace("UInt8 Float32", &"UInt8 ".repeat(19)),
        TEMPLATE.replace("%w(Int32 UInt8 Float32 Float64)", "other_names"),
        TEMPLATE.replace("{{num.id}}", "{{name.id}}"),
        format!("module Other\n{TEMPLATE}\nend"),
    ] {
        let doc = Document::new(&mut parser(), text, 1);
        assert!(Index::collect(&doc).methods.is_empty());
    }
}
