//! Follow assignments generated for a macro block's parameters at its body splice.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class Row
  def title : String; "title"; end
end
class Array(T)
  def [](index : Int32) : T; end
  def []?(index : Int32) : T?; end
end

macro bind_rows(*, minimum = nil, &action)
  {% for name, index in action.args %}
    {{ name }} = rows[{{ index }}]{% if minimum && index >= minimum %}?{% end %}
  {% end %}
  {{ action.body }}
end
"#;

fn query(lib: &str, source: &str, method: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///lib.cr", "text":lib
    }}));
    let uri = "file:///client.cr";
    let text = format!("require \"./lib\"\n{source}\n");
    let (before, after) = text.split_once('¦').unwrap();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("{before}{after}")}
    }}));
    let reply = server.request(json!({"id":1, "method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri},
        "position":{"line":before.matches('\n').count(), "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

#[test]
fn generated_assignments_use_the_callers_locals_at_the_splice() {
    let source = r#"def read(rows : Array(Row))
  bind_rows do |item|
    case item
    when String
      nil
    else
      item.ti¦tle
    end
  end
end"#;
    let target = query(LIB, source, "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
    assert_eq!(target[0]["range"]["start"], json!({"line":1,"character":6}));
    let other = source.replace("Array(Row)", "Array(Int32)");
    assert_eq!(query(LIB, &other, "definition"), json!([]));
}

#[test]
fn multiple_parameters_use_the_generated_index_and_nilability() {
    for (expr, expected) in [("f¦irst", "first : Row"), ("s¦econd", "second : Row?")] {
        let source = format!(
            "def read(rows : Array(Row))\n bind_rows(minimum: 1) {{ |first, second| {expr} }}\nend"
        );
        let hover = query(LIB, &source, "hover");
        assert_eq!(hover["contents"]["value"], expected, "{hover}");
    }
}

#[test]
fn missing_repeated_or_unbound_splices_do_not_guess() {
    let source = "def read(rows : Array(Row))\n bind_rows { |item| item.ti¦tle }\nend";
    for lib in [
        LIB.replace("{{ action.body }}", "nil"),
        LIB.replace(
            "{{ action.body }}",
            "{{ action.body }}\n  {{ action.body }}",
        ),
        LIB.replace("{{ name }} =", "other ="),
        LIB.replace("{{ name }} =", "{{ name }} = unknown\n  other ="),
    ] {
        assert_eq!(query(&lib, source, "definition"), json!([]), "{lib}");
    }
}

#[test]
fn generated_branches_join_before_the_body_and_respect_guards() {
    let lib = r#"macro fetch(&block)
  {% for slot in block.args %}
    if ready
      {{ slot }} = "title"
    else
      {{ slot }} = nil
    end
  {% end %}
  {{ block.body }}
end"#;
    let source = "def read(ready : Bool)\n fetch { |item| it¦em }\nend";
    let hover = query(lib, source, "hover");
    assert_eq!(hover["contents"]["value"], "item : String?", "{hover}");
    let guarded = lib.replace("{{ block.body }}", "return unless item\n  {{ block.body }}");
    let hover = query(&guarded, source, "hover");
    assert_eq!(hover["contents"]["value"], "item : String", "{hover}");
}

#[test]
fn the_first_statement_in_the_splice_has_not_executed_yet() {
    let source = r#"def read(rows : Array(Row))
  bind_rows do |item|
    unless item.is_a?(String)
      raise item.ti¦tle
    end
    item
  end
end"#;
    let target = query(LIB, source, "definition");
    assert_eq!(target[0]["uri"], "file:///lib.cr", "{target}");
    assert_eq!(target[0]["range"]["start"], json!({"line":1,"character":6}));
}
