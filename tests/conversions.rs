use microlite::{IndexExt, Server, document::Document, index::Index, parser};
use serde_json::json;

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
    server.index_stdlib(file, Some(TEMPLATE), Some("file:///sdk"));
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
        TEMPLATE.replace("%w(Int32 UInt8 Float32 Float64)", "other_names"),
        TEMPLATE.replace("{{num.id}}", "{{name.id}}"),
        format!("module Other\n{TEMPLATE}\nend"),
    ] {
        let doc = Document::new(&mut parser(), text, 1);
        assert!(Index::collect(&doc).methods.is_empty());
    }
}

// The float loop uses a literal operator table but a separate division method.
const ARITHMETIC: &str = r#"{% begin %}
  {% floats = %w(Float32 Float64) %}
  {% nums = %w(Int32 Float32 Float64) %}
  {% binaries = {"*" => "multiplying", "+" => "adding"} %}
  {% for float in floats %}
    struct {{float.id}}
      {% for num in nums %}
        {% for op, desc in binaries %}
          # Returns the result of {{desc.id}}.
          @[::Primitive(:binary)]
          def {{op.id}}(other : {{num.id}}) : self
          end
        {% end %}
      {% end %}
      @[::Primitive(:binary)]
      def /(other : {{float.id}}) : {{float.id}}
      end
    end
  {% end %}
{% end %}"#;

#[test]
fn primitive_methods_preserve_source_spans_across_header_spacing() {
    let text = ARITHMETIC.replace("def ", "def\t  ");
    let doc = Document::new(&mut parser(), text, 1);
    let index = Index::collect(&doc);
    assert_eq!(index.declarations.len(), 14);
    for method in &index.declarations {
        let start = doc.byte_offset(method.selection.start).unwrap();
        let end = doc.byte_offset(method.selection.end).unwrap();
        assert_eq!(&doc.text[start..end], method.name);
    }
}

#[test]
fn numeric_operators_have_typed_overloads_and_point_at_their_source() {
    let doc = Document::new(&mut parser(), ARITHMETIC.into(), 1);
    let index = Index::collect(&doc);
    assert_eq!(index.declarations.len(), 2 * (3 * 2 + 1));
    assert_eq!(index.symbols(), json!([]));
    assert_eq!(index.methods.len(), 2);

    let mut server = Server::default();
    let sdk = "file:///sdk";
    let operators = "file:///sdk/arithmetic.cr";
    for (uri, text) in [
        (operators, ARITHMETIC),
        ("file:///sdk/prelude.cr", "require \"./arithmetic\""),
        (
            "file:///sdk/big.cr",
            "struct Number\n  def *(other : BigFloat) : BigFloat; end\n  def /(other : BigFloat) : BigFloat; end\nend",
        ),
    ] {
        server.index_stdlib(uri, Some(text), Some(sdk));
    }
    let uri = "file:///app/main.cr";
    let text =
        "require \"big\"\ndef test(a : Float64, b : Float64)\n  a * b\n  a / b\n  a + 1\nend";
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"version":1}}}));
    for (line, op, target, rhs, ret) in [
        (2, "*", "binaries =", "Float64", "self"),
        (3, "/", "def /", "Float64", "Float64"),
        (4, "+", "binaries =", "Int32", "self"),
    ] {
        let (row, source) = ARITHMETIC
            .lines()
            .enumerate()
            .find(|(_, s)| s.contains(target))
            .unwrap();
        let col = source.find(op).unwrap();
        let mut query = |method: &str| {
            server
                .request(
                    json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                        "textDocument":{"uri":uri}, "position":{"line":line,"character":4}
                    }}),
                )
                .unwrap()["result"]
                .clone()
        };
        assert_eq!(
            query("definition"),
            json!([{"uri":operators,"range":{
                "start":{"line":row,"character":col},"end":{"line":row,"character":col+1}
            }}]),
            "{op}"
        );
        assert_eq!(
            query("hover")["contents"]["value"],
            format!("def {op}(other : {rhs}) : {ret}")
        );
    }
}

#[test]
fn numeric_operators_require_literal_inputs_and_primitive_annotations() {
    for text in [
        ARITHMETIC.replace("::Primitive", "Other"),
        ARITHMETIC.replace("%w(Float32 Float64)", "dynamic"),
        ARITHMETIC.replace("{{float.id}}", "{{other.id}}"),
        format!("module Other\n{ARITHMETIC}\nend"),
    ] {
        let doc = Document::new(&mut parser(), text, 1);
        assert!(Index::collect(&doc).methods.is_empty());
    }
}

#[test]
fn primitive_tables_can_exceed_sixteen_owners() {
    let owners = (0..32)
        .map(|i| format!("Number{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    for (template, table, name) in [
        (TEMPLATE, "%w(Int32 UInt8 Float32 Float64)", "to_i"),
        (ARITHMETIC, "%w(Float32 Float64)", "*"),
    ] {
        let source = template.replace(table, &format!("%w({owners})"));
        let index = Index::collect(&Document::new(&mut parser(), source, 1));
        for i in 0..32 {
            let owner = format!("Number{i}");
            assert!(
                index
                    .declarations
                    .iter()
                    .any(|d| d.owner() == owner && d.name == name),
                "{owner}#{name}"
            );
        }
    }
}

#[test]
fn primitive_loops_read_their_bindings_and_skip_only_unsupported_inputs() {
    let renamed = ARITHMETIC
        .replace("float", "kind")
        .replace("num", "input")
        .replace("binaries", "actions")
        .replace("op", "symbol")
        .replace("other", "operand")
        .replace("Float32", "Real")
        .replace('*', "%");
    let doc = Document::new(&mut parser(), renamed, 1);
    let index = Index::collect(&doc);
    assert!(
        index
            .declarations
            .iter()
            .any(|d| d.owner() == "Real" && d.signature == "def %(operand : Int32) : self")
    );
    let dynamic = ARITHMETIC.replace("{{op.id}}", "{{unknown.id}}");
    let doc = Document::new(&mut parser(), dynamic, 1);
    let index = Index::collect(&doc);
    assert_eq!(index.declarations.len(), 2);
    assert!(index.declarations.iter().all(|d| d.name == "/"));
}
