use microlite::Server;
use serde_json::{Value, json};

fn query(lib: &str, source: &str, method: &str) -> Value {
    let mut server = Server::default();
    let uri = "file:///app/main.cr";
    let (prefix, rest) = source.split_once('¦').unwrap();
    server.request(
        json!({"method":"microlite/file","params":{"uri":"file:///app/lib.cr","text":lib}}),
    );
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("require \"./lib\"\n{prefix}{rest}\n")}
    }}));
    let reply = server.request(json!({"method":format!("textDocument/{method}"),"id":1,"params":{
        "textDocument":{"uri":uri},"position":{
            "line":1+prefix.matches('\n').count(),"character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()
        }
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

#[test]
fn string_slices_inside_interpolated_return_types_expand_the_sdk_enum_pattern() {
    let model = r##"abstract struct Enum
  {% for name in %w(i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64) %}
    {% prefix = name.starts_with?('i') ? "Int".id : (name.starts_with?('u') ? "UInt".id : "Float".id) %}
    {% type = "#{prefix}#{name[1..-1].id}".id %}
    def to_{{name.id}} : {{type}}
      value.to_{{name.id}}
    end
    def to_{{name.id}}! : {{type}}
      value.to_{{name.id}}!
    end
  {% end %}
end
enum State
  Ready
end"##;
    for (name, ty) in [("i32", "Int32"), ("u16!", "UInt16"), ("f64", "Float64")] {
        let call = format!("State::Ready.to_¦{name}");
        let hit = query(model, &call, "definition");
        assert_eq!(
            hit[0]["range"]["start"],
            json!({"line":1,"character":2}),
            "{hit}"
        );
        let hover = query(model, &call, "hover");
        assert_eq!(hover["contents"]["value"], format!("def to_{name} : {ty}"));
    }
}

#[test]
fn stored_and_open_slices_work_on_words_and_collections() {
    let model = r#"macro expose(*names)
  {% tail = 1.. %}
  {% for name in names[tail] %}
    def self.{{name[1...-1].id}}; end
  {% end %}
  {% for name in %w(alpha beta gamma)[...names.size - 1] %}
    def self.{{name.id}}; end
  {% end %}
end
class Names
  expose "first", "øtitle!", "•count!"
end"#;
    for name in ["title", "count", "alpha", "beta"] {
        let result = query(model, &format!("Names.¦{name}"), "definition");
        assert_eq!(result[0]["range"]["start"]["line"], 10, "{name}: {result}");
    }
    for name in ["irs", "gamma"] {
        assert_eq!(
            query(model, &format!("Names.¦{name}"), "definition"),
            json!([])
        );
    }
}

#[test]
fn enumerating_a_range_keeps_its_properties_and_limits() {
    let model = r#"macro label(span)
  {% if span.is_a?(RangeLiteral) && span.excludes_end? %}
    {% for char in span.to_a %}
      def self.letter_{{char.id}}; end
    {% end %}
  {% end %}
end
class Names
  label 'a'...'c'
end"#;
    for name in ["a", "b"] {
        let hit = query(model, &format!("Names.letter_¦{name}"), "definition");
        assert_eq!(hit[0]["range"]["start"]["line"], 8, "{hit}");
    }
    assert_eq!(query(model, "Names.letter_¦c", "definition"), json!([]));
    let huge = model.replace("'a'...'c'", "0...100000000");
    assert_eq!(query(&huge, "Names.letter_¦0", "definition"), json!([]));
}
