use serde_json::json;
use uvite::Server;

fn generated(source: &str) -> Vec<String> {
    let uri = "file:///app/main.cr";
    let text = format!("{source}\nExample.");
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":text}
    }}));
    let reply = server
        .request(json!({"id":1,"method":"textDocument/completion","params":{
            "textDocument":{"uri":uri},"position":{"line":source.lines().count(),"character":8}
        }}))
        .unwrap();
    let mut names = reply["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .filter(|name| name.starts_with("generated_"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[test]
fn unions_select_an_arm_using_ast_classes_even_without_the_sdk() {
    let source = r#"macro expose(*args)
  {% for arg, i in args %}
    {% if arg.is_a?(StringLiteral | SymbolLiteral) %}
      def self.generated_{{arg.id}}; end
    {% elsif arg.is_a?(NoReturn | (NumberLiteral | ::NumberLiteral)) %}
      def self.generated_number; end
    {% elsif arg.is_a?(String | Project::Call) %}
      def self.generated_runtime; end
    {% else %}
      def self.generated_other_{{i}}; end
    {% end %}
  {% end %}
end
class Example
  expose "text", :token, 42, foo
end"#;
    assert_eq!(
        generated(source),
        [
            "generated_number",
            "generated_other_3",
            "generated_text",
            "generated_token"
        ]
    );
}

#[test]
fn union_members_can_be_parents_and_preserve_the_expression() {
    let source = r#"macro expose(*args)
  {% for expr, i in args %}
    {% if expr.is_a?(BinaryOp | UnaryExpression) %}
      def self.generated_{{expr.class_name.id}}; end
    {% elsif expr.is_a?(NumberLiteral | ASTNode) %}
      def self.generated_other_{{i}}; end
    {% end %}
  {% end %}
end
class Example
  expose true && false, !false, alignof(Int32), sizeof(Int32), :other
end"#;
    assert_eq!(
        generated(source),
        [
            "generated_AlignOf",
            "generated_And",
            "generated_Not",
            "generated_SizeOf",
            "generated_other_4"
        ]
    );
}

#[test]
fn shorthand_guards_keep_nil_distinct_from_the_nil_literal_class() {
    let source = r#"macro expose(*args)
  {% for arg in args.select(&.is_a?(SymbolLiteral? | StringLiteral)) %}
    def self.generated_{{arg.class_name.id}}; end
  {% end %}
end
class Example
  expose :name, "text", nil
end"#;
    assert_eq!(
        generated(source),
        ["generated_StringLiteral", "generated_SymbolLiteral"]
    );
}

#[test]
fn unresolved_guard_receivers_do_not_select_a_fallback() {
    let source = r#"macro expose(arg)
  {% if arg.unknown.is_a?(StringLiteral | SymbolLiteral) %}
    def self.generated_yes; end
  {% else %}
    def self.generated_no; end
  {% end %}
end
class Example
  expose :token
end"#;
    assert!(generated(source).is_empty());
}
