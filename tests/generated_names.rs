//! A macro can turn each statement in its block into a method. Definition
//! goes to the statement that names the method, not just to the macro call.
use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///contract.cr";
const SOURCE: &str = r#"class Contract
  macro schema(&block)
    {% for field in block.body.expressions %}
      def {{ field.args[0].id }} : {{ field.args[1] }}
        raise ""
      end
      def {{ field.args[0].id }}_present? : Bool
        true
      end
    {% end %}
    def to_input : String
      ""
    end
  end
  macro flags(*names)
    {% for name in names %}
      def {{ name.id }}? : Bool
        true
      end
    {% end %}
  end
end
class Create < Contract
  schema do
    required :name, String, filled: true
    optional :user_name, String, same_as: :name
    optional "age", Int32
  end
  flags draft, :hidden
end
input = Create.new
input.name
input.user_name
input.age
input.name_present?
input.user_name_present?
input.to_input
input.draft?
input.hidden?"#;

fn server(source: &str) -> Server {
    let mut s = Server::default();
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"languageId":"crystal","version":1,"text":source
        }}}),
    );
    s
}

fn definition(s: &mut Server, line: usize) -> Value {
    s.request(json!({"id":1,"method":"textDocument/definition","params":{
        "textDocument":{"uri":URI},"position":{"line":line,"character":7}
    }}))
    .unwrap()["result"]
        .take()
}

fn word(source: &str, result: &Value) -> (u64, String) {
    let result = if result.is_array() {
        assert_eq!(result.as_array().unwrap().len(), 1, "{result}");
        &result[0]
    } else {
        result
    };
    let range = &result["range"];
    let line = range["start"]["line"].as_u64().unwrap();
    let col = |end: &str| range[end]["character"].as_u64().unwrap() as usize;
    let text = source.lines().nth(line as usize).unwrap();
    (line, text[col("start")..col("end")].into())
}

#[test]
fn definition_selects_the_statement_that_names_a_generated_method() {
    let mut s = server(SOURCE);
    for (line, expected, text) in [
        (31, 24, "name"),
        (32, 25, "user_name"),
        (33, 26, "age"),
        (34, 24, "name"),
        (35, 25, "user_name"),
        // Nothing in the block names this one.
        (36, 23, "schema"),
        // Names listed on the call itself keep the call.
        (37, 28, "flags"),
        (38, 28, "flags"),
    ] {
        let result = definition(&mut s, line);
        assert_eq!(word(SOURCE, &result), (expected, text.into()), "{line}");
    }
}

#[test]
fn repeated_names_keep_the_macro_call() {
    let source = SOURCE.replace("optional \"age\", Int32", "optional \"name\", Int32");
    let mut s = server(&source);
    assert_eq!(
        word(&source, &definition(&mut s, 31)),
        (23, "schema".into())
    );
}
