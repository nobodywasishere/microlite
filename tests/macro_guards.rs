use microlite::Server;
use serde_json::json;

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

#[test]
fn computed_constants_use_their_own_scope_and_emit_syntax_before_testing_truth() {
    let source = r#"module Config
  VERSION = "1.2.3"
  OLD = {{ compare_versions(VERSION, "2.0.0") < 0 }}
  MODERN = {{ !OLD }}
  TEXT = {{ "false".id }}
end
class Example
  VERSION = "3.0.0"
  OLD = false
  {% if Config::OLD %}
    def self.generated_old; end
  {% end %}
  {% if Config.constant(:MODERN) %}
    def self.generated_modern; end
  {% else %}
    def self.generated_legacy; end
  {% end %}
  {% if Config::TEXT %}
    def self.generated_text; end
  {% end %}
end"#;
    assert_eq!(generated(source), ["generated_legacy", "generated_old"]);
}

#[test]
fn unknown_computed_constants_never_choose_a_branch_or_borrow_callers_locals() {
    let source = r#"module Config
  ENABLED = {{ expression }}
end
macro expose(local)
  {% if Config::ENABLED %}
    def self.generated_true; end
  {% else %}
    def self.generated_false; end
  {% end %}
end
class Example
  expose true
end"#;
    for expr in [
        "local",
        "ENABLED",
        "read_file(\"missing\")",
        "env(\"EXAMPLE\")",
        "missing()",
    ] {
        assert_eq!(
            generated(&source.replace("expression", expr)),
            Vec::<String>::new(),
            "{expr}"
        );
    }
    assert_eq!(
        generated(&source.replace("expression", "true")),
        ["generated_true"]
    );
    assert_eq!(
        generated(&source.replace("expression", "nil")),
        ["generated_false"]
    );
}

#[test]
fn optional_resolution_distinguishes_absent_names_from_unknown_values() {
    let source = r#"OPTION = {{ unknown() }}
macro expose(path)
  {% if path.resolve? %}
    def self.generated_true; end
  {% else %}
    def self.generated_false; end
  {% end %}
end
class Example
  expose OPTION
end"#;
    assert!(generated(source).is_empty());
    assert_eq!(
        generated(&source.replace("expose OPTION", "expose ABSENT")),
        ["generated_false"]
    );
    assert_eq!(
        generated(&source.replace("unknown()", "true")),
        ["generated_true"]
    );
}
