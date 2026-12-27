//! A macro can run the caller's block inside a method it generates. Bare
//! calls in that block use the generated method's receiver.
use microlite::Server;
use serde_json::{Value, json};

const NOTES: &str = "file:///app/notes.cr";
const BASE: &str = r#"abstract class Action
  def shown : Int32; 1; end
  protected def store : Store; Store.new; end
  private def secret : Int32; 1; end
  def self.setting : Int32; 1; end

  macro call(&body)
    def call
      %result = {{ yield }}
      %result
    end
  end
  macro factory(&block)
    def self.build
      {{ block.body }}
    end
  end
  macro twice(&block)
    def first
      {{ block.body }}
    end
    def self.second
      {{ block.body }}
    end
  end
  macro options(&block)
    {{ block.body }}
  end
end
class Store
  def transaction(&); yield self; end
end"#;
// The macro itself comes from a loop, and wraps the block in another macro.
const ROUTES: &str = r#"abstract class Action
  {% for method in %w(get post) %}
    macro {{method.id}}(url, name, *, before = nil, &block)
      \{% class_name = name.id.stringify.camelcase %}
      \{% if @type.has_constant?(class_name) %}
        \{% name.raise "duplicate" %}
      \{% end %}
      class \{{class_name.id}} < ::\{{@type}}
        call do
          \{{ yield }}
        end
      end
    end
  {% end %}
end"#;

fn server(source: &str) -> Server {
    let mut server = Server::default();
    server.request(
        json!({"id":0,"method":"initialize","params":{"workspaceFolders":[
            {"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr"}]}}
        ]}}),
    );
    server.index_source("file:///app/base.cr", Some(BASE), None);
    server.index_source("file:///app/routes.cr", Some(ROUTES), None);
    server.index_source(NOTES, Some(source), None);
    // The program imports the macros before their consumer, which doesn't
    // require them itself.
    server.index_source(
        "file:///app/main.cr",
        Some("require \"./base\"\nrequire \"./routes\"\nrequire \"./notes\""),
        None,
    );
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":NOTES, "version":1, "text":source
        }}}),
    );
    server
}

fn target(server: &mut Server, before: &str) -> Value {
    let response = server
        .request(json!({"id":1,"method":"textDocument/definition","params":{
            "textDocument":{"uri":NOTES}, "position":{
                "line":before.matches('\n').count(),
                "character":before.rsplit('\n').next().unwrap().len()
            }
        }}))
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    let hits = response["result"].as_array().unwrap();
    assert!(hits.len() < 2, "{response}");
    hits.first()
        .map_or(Value::Null, |hit| hit["range"]["start"]["line"].clone())
}

fn definition(marked: &str) -> Value {
    let (before, after) = marked.split_once('¦').unwrap();
    target(&mut server(&format!("{before}{after}")), before)
}

#[test]
fn a_block_inside_a_generated_method_uses_that_methods_receiver() {
    for (call, line) in [
        ("sho¦wn", json!(1)),
        ("sto¦re", json!(2)),
        ("sec¦ret", json!(3)),
        ("store.trans¦action { |tx| tx }", json!(30)),
        ("store.transaction { |tx| tx.trans¦action { } }", json!(30)),
        ("store.transaction { |tx| sho¦wn }", json!(1)),
        ("sett¦ing", Value::Null),
    ] {
        for source in [
            format!("class Notes < Action\n  call do\n    {call}\n  end\nend"),
            format!("class Notes < Action\n  post \"/notes\", :create do\n    {call}\n  end\nend"),
        ] {
            assert_eq!(definition(&source), line, "{source}");
        }
    }
}

#[test]
fn only_an_unambiguous_instance_method_changes_the_receiver() {
    for (name, call, line) in [
        ("factory", "sett¦ing", json!(4)),
        ("factory", "sho¦wn", Value::Null),
        // The two copies run on different receivers.
        ("twice", "sho¦wn", Value::Null),
        // This block runs in the class body.
        ("options", "sho¦wn", Value::Null),
        ("options", "sett¦ing", json!(4)),
    ] {
        let source = format!("class Notes < Action\n  {name} do\n    {call}\n  end\nend");
        assert_eq!(definition(&source), line, "{source}");
    }
}

#[test]
fn hosts_follow_edits_before_and_inside_the_block() {
    let source = "class Notes < Action\n  post \"/notes\", :create do\n    store\n  end\nend";
    let mut server = server(source);
    let at = |text: &str, name: &str| text[..text.find(name).unwrap() + 1].to_owned();
    assert_eq!(target(&mut server, &at(source, "store")), 2);
    let moved = format!("class Other\n  def run; end\nend\n\n{source}");
    let edited = moved.replace("    store\n", "    shown\n    store\n");
    for (version, text) in [(2, &moved), (3, &edited), (4, &moved)] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":NOTES,"version":version}, "contentChanges":[{"text":text}]
        }}));
        assert_eq!(target(&mut server, &at(text, "store")), 2, "{text}");
    }
}
