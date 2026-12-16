use serde_json::json;
use uvite::{Server, document::Document, index::Index, parser};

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
    server.request(json!({"method":"uvite/stdlib","params":{"uri":file,"rootUri":"file:///sdk","text":SOURCE}}));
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
    assert_eq!(members[3].owner, "Box::Café");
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
