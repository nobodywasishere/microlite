use microlite::{IndexExt, Server, SpanExt, document::Document, index::Index, parser};
use serde_json::json;

const SOURCE: &str = r#"class File
  {% begin %}
    # Reads a file.
    def self.read(path : String, {% if compare_versions(Crystal::VERSION, "1.5.0") >= 0 %} @[Deprecated("old 💡")] {% end %} blocking = nil) : String
      path
    end
  {% end %}
end"#;

#[test]
fn literal_method_in_an_unconditional_template_has_real_parameters_and_source_locations() {
    let mut server = Server::default();
    let file = "file:///sdk/file.cr";
    let uri = "file:///app/main.cr";
    server.request(json!({"method":"microlite/stdlib","params":{"uri":file,"rootUri":"file:///sdk","text":SOURCE}}));
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"text":"File.read(\"hello\")","version":1
        }}}),
    );
    let mut request = |method: &str| {
        server
            .request(
                json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                    "textDocument":{"uri":uri},"position":{"line":0,"character":6}
                }}),
            )
            .unwrap()["result"]
            .clone()
    };
    assert_eq!(
        request("definition"),
        json!([{"uri":file,"range":{
            "start":{"line":3,"character":13},"end":{"line":3,"character":17}
        }}])
    );
    let hover = request("hover");
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Reads a file.")
    );
    let doc = Document::new(&mut parser(), SOURCE.into(), 1);
    let index = Index::collect(&doc);
    let method = &index.declarations[1];
    assert_eq!(method.parameters.len(), 2);
    assert_eq!(method.parameters[1].label, "blocking = nil");
}

#[test]
fn declarations_keep_their_namespace_visibility_and_original_utf16_columns() {
    let text = "module Box\r\n  {% begin %} # 💡\r\n    private def secret; end\r\n    class Café; def find; end; end\r\n  {% end %}\r\n  {% begin %} '💎'; def ok; end {% end %}\r\nend";
    let doc = Document::new(&mut parser(), text.into(), 1);
    let index = Index::collect(&doc);
    let members = &index.declarations;
    assert_eq!(
        members.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
        ["Box", "secret", "Café", "find", "ok"]
    );
    assert!(members[1].private);
    assert_eq!(members[3].owner(), "Box::Café");
    assert_eq!(
        members[4].selection.json()["start"],
        json!({"line":5,"character":"  {% begin %} '💎'; def ".encode_utf16().count()})
    );
}

#[test]
fn conditional_and_generated_members_and_template_imports_stay_opaque() {
    let text = r#"require "./real"
{% begin %}
  require "./not_an_import"
  {% if flag?(:demo) %}
    def hidden; end
  {% else %}
    def other; end
  {% end %}
  def visible; end
{% end %}
{% if flag?(:demo) %}
  {% begin %} def uncertain; end {% end %}
{% end %}
{% begin %}
  def {{ name }}; end
{% end %}
{% begin %}
  def prefix_{{ name }}; end
{% end %}
{% begin %}
  def prefix_{% if flag?(:demo) %}suffix{% end %}; end
{% end %}
{% begin %}
  class Foo::{{ name }}; end
{% end %}
"#;
    let doc = Document::new(&mut parser(), text.into(), 1);
    let index = Index::collect(&doc);
    assert_eq!(index.requires, ["./real"]);
    assert_eq!(
        index
            .declarations
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["visible"]
    );
}

// Same declaration shapes as Crystal's numeric primitives, with unrelated
// method and variable names. Literal and interpolated methods share a loop.
const PRIMITIVES: &str = r#"{% begin %}
  {% owners = %w[Int32 UInt8] %}
  {% conversions = {as_code: Int32, as_byte: UInt8} %}
  {% for receiver in owners %}
    struct {{ receiver.id }}
      @[::Primitive(:unchecked_convert)]
      def codepoint : Char
      end

      {% for key, result in conversions %}
        @[::Primitive(:convert)]
        @[Raises]
        def {{ key.id }} : {{ result }}
        end
        @[::Primitive(:unchecked_convert)]
        def {{ key.id }}! : {{ result }}
        end
      {% end %}

      {% for rhs in owners %}
        {% for operator, description in {"+" => "adding", "-" => "subtracting"} %}
          @[::Primitive(:binary)]
          def &{{ operator.id }}(operand : {{ rhs.id }}) : self
          end
        {% end %}
      {% end %}
    end
  {% end %}
{% end %}"#;

#[test]
fn primitive_tables_bind_multiple_literal_inputs_and_preserve_source_tokens() {
    let doc = Document::new(&mut parser(), PRIMITIVES.into(), 1);
    let index = Index::collect(&doc);
    assert_eq!(index.declarations.len(), 2 * (1 + 4 + 4));
    assert_eq!(index.symbols(), json!([]));
    for (owner, signature, key, anchor) in [
        (
            "Int32",
            "def codepoint : Char",
            "codepoint",
            "def codepoint",
        ),
        ("UInt8", "def as_code : Int32", "as_code", "as_code:"),
        ("Int32", "def as_byte! : UInt8", "as_byte", "as_byte:"),
        ("Int32", "def &+(operand : UInt8) : self", "+", "adding"),
        (
            "UInt8",
            "def &-(operand : Int32) : self",
            "-",
            "subtracting",
        ),
    ] {
        let d = index
            .declarations
            .iter()
            .find(|d| d.owner() == owner && d.signature == signature)
            .unwrap_or_else(|| panic!("{owner} {signature}"));
        let (line, source) = PRIMITIVES
            .lines()
            .enumerate()
            .find(|(_, s)| s.contains(anchor))
            .unwrap();
        let col = source.find(key).unwrap();
        assert_eq!(
            d.selection.json(),
            json!({
              "start":{"line":line,"character":col},"end":{"line":line,"character":col+key.len()}
            })
        );
    }
}

#[test]
fn primitive_lookup_uses_the_concrete_owner_and_declared_return_type() {
    let mut server = Server::default();
    let sdk = "file:///sdk/primitives.cr";
    let uri = "file:///app/main.cr";
    server.request(json!({"method":"microlite/stdlib","params":{"uri":sdk,"rootUri":"file:///sdk","text":PRIMITIVES}}));
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{
          "uri":uri,"text":"require \"primitives\"\na = 1.codepoint\na\n1.0.codepoint\n1.as_byte!.codepoint","version":1
    }}}));
    let mut query = |method: &str, line: u32, character: u32| {
        server
            .request(
                json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                    "textDocument":{"uri":uri},"position":{"line":line,"character":character}
                }}),
            )
            .unwrap()["result"]
            .clone()
    };
    let target = json!([{"uri":sdk,"range":{"start":{"line":6,"character":10},"end":{"line":6,"character":19}}}]);
    assert_eq!(query("definition", 1, 8), target);
    assert_eq!(query("hover", 2, 0)["contents"]["value"], "a : Char");
    assert_eq!(query("definition", 3, 6), json!([]));
    assert_eq!(query("definition", 4, 13), target);
}

#[test]
fn dynamic_or_conditional_primitive_stubs_do_not_invalidate_a_known_sibling() {
    let text = r#"{% begin %}
  {% for t in %i(Int32) %}
    struct {{ t.id }}
      {% if flag?(:demo) %}
        @[::Primitive(:unchecked_convert)]
        def hidden : Char
        end
      {% end %}
      @[::Primitive(:unchecked_convert)]
      def {{ unknown.id }} : Char
      end
      @[::Primitive(:unchecked_convert)]
      # This comment mentions def read : Char
      def read : Char
      end
    end
  {% end %}
  {% for t in later %}
    struct {{t.id}}
      @[::Primitive(:unchecked_convert)]
      def late : Char
      end
    end
  {% end %}
  {% later = %w(UInt8) %}
{% end %}"#;
    let doc = Document::new(&mut parser(), text.into(), 1);
    let index = Index::collect(&doc);
    assert_eq!(index.declarations.len(), 1);
    let d = &index.declarations[0];
    assert_eq!(d.signature, "def read : Char");
    assert_eq!(d.owner(), "Int32");
    assert_eq!(
        d.selection.json()["start"],
        json!({"line":13,"character":10})
    );
}
