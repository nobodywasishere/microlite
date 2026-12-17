use microlite::Server;
use serde_json::json;

const MAIN: &str = "file:///app/my%20file.cr";

fn generated(server: &mut Server, version: i32, source: &str) -> Vec<String> {
    let text = format!("{source}\nExample.");
    if version == 1 {
        server.request(json!({"method":"textDocument/didOpen","params":{
            "textDocument":{"uri":MAIN,"version":version,"text":text}
        }}));
    } else {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":MAIN,"version":version},"contentChanges":[{"text":text}]
        }}));
    }
    let response = server
        .request(json!({
            "id":version,"method":"textDocument/completion","params":{
                "textDocument":{"uri":MAIN},"position":{"line":source.lines().count(),"character":8}
            }
        }))
        .unwrap();
    let mut names = response["result"]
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
fn parts_of_a_continued_pattern_remain_syntax_at_the_call_site() {
    let source = r##"macro expose(pattern)
  {% for part, i in pattern.expressions %}
    {% if part.is_a?(Call) %}
      def self.generated_{{i}}_{{part.name}}; end
    {% else %}
      def self.generated_{{i}}_{{part.class_name.id}}; end
    {% end %}
  {% end %}
end
class Example
  expose "#{timestamp} - #{source(after: ": ")}#{message}" \
         "#{data(before: ", ")}#{exception}"
end"##;
    assert_eq!(
        generated(&mut Server::default(), 1, source),
        [
            "generated_0_timestamp",
            "generated_1_StringLiteral",
            "generated_2_source",
            "generated_3_message",
            "generated_4_data",
            "generated_5_exception"
        ]
    );
}

#[test]
fn argument_locations_follow_repeated_values_edits_and_unicode() {
    let source = r#"macro expose(*values)
  {% for item in values %}
    {% if item.filename == "/app/my file.cr" %}
      def self.generated_{{item.line_number}}_{{item.column_number}}_{{item.end_line_number}}_{{item.end_column_number}}; end
    {% end %}
  {% end %}
end
class Example
  expose "💎", "💎"
end"#;
    let mut server = Server::default();
    assert_eq!(
        generated(&mut server, 1, source),
        ["generated_9_10_9_12", "generated_9_15_9_17"]
    );
    assert_eq!(
        generated(&mut server, 2, &source.replace("  expose", "\n expose")),
        ["generated_10_14_10_16", "generated_10_9_10_11"]
    );
}

#[test]
fn syntax_properties_drive_generation_through_nested_calls_and_types() {
    let source = r#"macro expose(&block)
  {% for node in block.body.expressions %}
    {% if node.is_a?(Def) %}
      def self.generated_{{node.name}}_{{node.block_arg.name}}_{{node.free_vars.first}}; end
    {% elsif node.is_a?(Case) %}
      def self.generated_{{node.whens.first.conds.last.id}}; end
    {% elsif node.is_a?(ClassDef) %}
      def self.generated_{{node.name(generic_args: false).id}}_{{node.type_vars.first}}; end
    {% end %}
  {% end %}
end
class Example
  expose do
    def map(x : T, &block : T ->) forall T
      yield x
    end
    case mode
    when :first, :second
      dispatch
    end
    class Wrapper(T)
    end
  end
end"#;
    assert_eq!(
        generated(&mut Server::default(), 1, source),
        [
            "generated_Wrapper_T",
            "generated_map_block_T",
            "generated_second"
        ]
    );
}

#[test]
fn magic_lines_distinguish_definition_from_call_and_track_edits() {
    let text = r#"# source
macro expose(start = __LINE__, finish = __END_LINE__)
  def self.generated_{{start}}_{{finish}}_{{__LINE__}}; end
end
class Example
  expose(
  )
  expose(99, 100)
  expose(
    __LINE__
  )
end"#;
    let mut server = Server::default();
    assert_eq!(
        generated(&mut server, 1, text),
        ["generated_10_11_3", "generated_6_7_3", "generated_99_100_3"]
    );
    // Keep the total number of lines and the invocations fixed while
    // changing the definition's position.
    let shifted = text
        .replace("# source\n", "")
        .replace("class Example", "\nclass Example");
    assert_eq!(
        generated(&mut server, 2, &shifted),
        ["generated_10_11_2", "generated_6_7_2", "generated_99_100_2"]
    );
    let moved = shifted.replace("  expose(\n", "\n  expose(\n");
    assert_eq!(
        generated(&mut server, 3, &moved),
        ["generated_12_13_2", "generated_7_8_2", "generated_99_100_2"]
    );
}

#[test]
fn inline_magic_lines_use_the_containing_file_and_reexpand_after_relocation() {
    let text = r#"class Example
  {% begin %}
    def self.generated_{{__LINE__}}; end
  {% end %}
end"#;
    let mut server = Server::default();
    assert_eq!(generated(&mut server, 1, text), ["generated_3"]);
    assert_eq!(
        generated(&mut server, 2, &format!("\n{text}")),
        ["generated_4"]
    );
}

#[test]
fn large_constant_and_annotation_evidence_follows_the_buffer() {
    let mut server = Server::default();
    let source = r#"annotation Mark; end
TABLE = ["payload", :current]
class Example
  @[Mark("annotation_text")]
  def marker; end
  {% if TABLE.first.size == 70000 && @type.methods.first.annotation(Mark)[0].size == 12000 %}
    def self.generated_{{TABLE.last.id}}; end
  {% end %}
end"#
        .replace("payload", &"x".repeat(70_000))
        .replace("annotation_text", &"y".repeat(12_000));
    assert_eq!(generated(&mut server, 1, &source), ["generated_current"]);
    let edited = source.replace(":current", ":changed");
    assert_eq!(generated(&mut server, 2, &edited), ["generated_changed"]);
    let shorter = edited.replacen("yyyy", "y", 1);
    assert!(generated(&mut server, 3, &shorter).is_empty());
}
