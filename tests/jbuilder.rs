//! A Jbuilder template is ordinary Crystal that runs inside the action that
//! renders it. The compiler inserts it with a generator Microlite never runs.
use microlite::Server;
use serde_json::{Value, json};

const LIST: &str = "file:///app/src/views/notes/list.jbuilder";
const SHOW: &str = "file:///app/src/views/errors/show.jbuilder";
const PARTIAL: &str = "file:///app/src/views/notes/partials/note.jbuilder";
const NOTES: &str = "file:///app/src/notes.cr";
const JBUILDER: &str = "file:///app/lib/jbuilder/src/jbuilder.cr";

const LIBRARY: &str = r#"class Jbuilder
  def self.new(&)
    new.tap { |json| yield json }
  end
  def initialize; end
  def tap(&); yield self; self; end
  def array!(key : String, array, &)
    value = [] of Jbuilder
    array.each do |item|
      value << Jbuilder.new do |json|
        yield json, item
      end
    end
  end
  macro embed(filename, io_name, layout_file = nil)
    {{ io_name.id }} << ({{ run("./jbuilder/template_compiler.cr", "embed", "", filename, layout_file || "", filename.filename || "") }}).to_json
  end
end"#;

// The template name comes from the type, so no caller spells out the file.
const ACTION: &str = r#"abstract class Action
  def viewer : User; User.new; end
  macro get(path, name, &block)
    class {{ name.id.stringify.camelcase.id }} < Action
      def call
        {{ block.body }}
      end
    end
  end
  macro render(template = nil)
    Views.render {{ template }}, action_type: {{ @type }}
  end
end
module Views
  macro render(template = nil, *, action_type = nil)
    {% parts = action_type.resolve.name.split("::").map(&.underscore) %}
    {% filename = "src/views/" + (template || parts.join("/")) + ".jbuilder" %}
    {% raise "missing" unless file_exists?(filename) %}
    String.build do |%output|
      ::Jbuilder.embed {{ filename }}, %output
    end
  end
end"#;

const SOURCE: &str = r#"class User
  def name : String; ""; end
end
class Note
  def title : String; ""; end
  def body : String; ""; end
end
class Notes < Action
  get "/list", :list do
    notes = [Note.new]
    render
  end
  get "/fail", :fail do
    message = "no"
    render "errors/show"
  end
end"#;

const TEMPLATE: &str = r#"json.total notes
json.name viewer.name
json.array!("notes", notes) do |json, item|
  json.title item.title
end"#;

fn project() -> Server {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{
        "workspaceFolders":[{"uri":"file:///app"}],
        "initializationOptions":{"entrypoints":[{"path":"src/main.cr"}]}
    }}));
    for (uri, text) in [
        (
            "file:///app/src/main.cr",
            "require \"../lib/jbuilder/src/jbuilder\"\nrequire \"./prelude\"\nrequire \"./action\"\nrequire \"./notes\"",
        ),
        (
            "file:///app/src/prelude.cr",
            "class Array(T)\n  def each(& : T ->); end\n  def <<(value : T); self; end\nend",
        ),
        (JBUILDER, LIBRARY),
        (
            "file:///app/lib/jbuilder/src/jbuilder/template_compiler.cr",
            "",
        ),
        ("file:///app/src/action.cr", ACTION),
        (NOTES, SOURCE),
        (LIST, TEMPLATE),
        (SHOW, "json.error message"),
        (PARTIAL, "json.title note.title"),
    ] {
        s.index_source(uri, Some(text), None);
    }
    s
}

fn open(s: &mut Server, uri: &str, text: &str) {
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":"crystal","version":1,"text":text
        }}}),
    );
}

fn at(s: &mut Server, uri: &str, method: &str, line: usize, col: usize) -> Value {
    let mut reply = s
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":uri},"position":{"line":line,"character":col}
            }}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{method}: {reply}");
    reply["result"].take()
}

fn hover(s: &mut Server, uri: &str, line: usize, col: usize) -> String {
    at(s, uri, "hover", line, col)["contents"]["value"]
        .as_str()
        .unwrap_or_default()
        .into()
}

fn target(s: &mut Server, uri: &str, line: usize, col: usize) -> (String, u64) {
    let result = at(s, uri, "definition", line, col);
    let first = if result.is_array() {
        assert_eq!(result.as_array().unwrap().len(), 1, "{result}");
        &result[0]
    } else {
        &result
    };
    (
        first["uri"].as_str().unwrap_or_default().into(),
        first["range"]["start"]["line"].as_u64().unwrap_or_default(),
    )
}

#[test]
fn templates_use_the_action_that_renders_them() {
    let mut s = project();
    open(&mut s, LIST, TEMPLATE);
    assert_eq!(target(&mut s, LIST, 0, 11), (NOTES.into(), 9));
    assert!(hover(&mut s, LIST, 0, 11).contains("notes : Array(Note)"));
    // The template runs with the action's own receiver.
    assert_eq!(
        target(&mut s, LIST, 1, 10),
        ("file:///app/src/action.cr".into(), 1)
    );
    assert_eq!(target(&mut s, LIST, 1, 17), (NOTES.into(), 1));
    assert_eq!(target(&mut s, LIST, 0, 0), (JBUILDER.into(), 0));
    assert_eq!(target(&mut s, LIST, 2, 5), (JBUILDER.into(), 6));
}

#[test]
fn array_items_keep_their_type_through_nested_blocks() {
    let mut s = project();
    open(&mut s, LIST, TEMPLATE);
    assert_eq!(hover(&mut s, LIST, 3, 13), "item : Note");
    assert_eq!(target(&mut s, LIST, 3, 18), (NOTES.into(), 4));
}

#[test]
fn explicit_names_select_one_renderer() {
    let mut s = project();
    open(&mut s, SHOW, "json.error message\njson.notes notes");
    assert_eq!(target(&mut s, SHOW, 0, 11), (NOTES.into(), 13));
    // Another action's locals are not visible here.
    assert_eq!(at(&mut s, SHOW, "definition", 1, 11), json!([]));
}

#[test]
fn a_template_without_a_renderer_still_has_a_builder() {
    let mut s = project();
    open(&mut s, PARTIAL, "json.array!(\"a\", rows)");
    for _ in 0..2 {
        assert_eq!(target(&mut s, PARTIAL, 0, 0), (JBUILDER.into(), 0));
        assert_eq!(target(&mut s, PARTIAL, 0, 5), (JBUILDER.into(), 6));
    }
}

#[test]
fn edits_keep_the_template_and_never_treat_text_as_markup() {
    let mut s = project();
    open(&mut s, LIST, TEMPLATE);
    s.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":LIST,"version":2},
        "contentChanges":[{"text":"json.mark \"<% %>\"\njson.total notes"}]
    }}));
    assert_eq!(target(&mut s, LIST, 1, 11), (NOTES.into(), 9));
    // A new local in the action is visible without saving it.
    let edited = SOURCE.replace("notes = [Note.new]", "\n    notes = [User.new]");
    open(&mut s, NOTES, &edited);
    assert_eq!(target(&mut s, LIST, 1, 11), (NOTES.into(), 10));
    assert!(hover(&mut s, LIST, 1, 11).contains("Array(User)"));
}

#[test]
fn deleting_a_template_retires_the_check_for_it() {
    let mut s = project();
    let source = SOURCE.replace("class Notes", "{% if file_exists?(\"src/views/errors/show.jbuilder\") %}\ndef found; end\n{% end %}\nfound\nclass Notes");
    open(&mut s, NOTES, &source);
    let line = source.lines().position(|l| l == "found").unwrap();
    assert_eq!(target(&mut s, NOTES, line, 1).1 as usize, line - 3);
    // An edit leaves the file in place.
    open(&mut s, SHOW, "json.error message");
    s.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":SHOW,"version":2},"contentChanges":[{"text":"json.other message"}]
    }}));
    assert_eq!(target(&mut s, NOTES, line, 1).1 as usize, line - 3);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":SHOW}}}));
    s.index_source(SHOW, None, None);
    assert_eq!(at(&mut s, NOTES, "definition", line, 1), json!([]));
}

fn diagnostics(s: &mut Server, uri: &str) -> Value {
    s.request(json!({"id":1,"method":"textDocument/diagnostic","params":{
        "textDocument":{"uri":uri}
    }}))
    .unwrap()["result"]["items"]
        .take()
}

#[test]
fn diagnostics_treat_the_template_as_crystal() {
    let mut s = project();
    open(&mut s, LIST, TEMPLATE);
    assert_eq!(diagnostics(&mut s, LIST), json!([]));
    s.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":LIST,"version":2},
        "contentChanges":[{"text":format!("{TEMPLATE}\njson.total notes")}]
    }}));
    assert_eq!(diagnostics(&mut s, LIST), json!([]));

    // A fix for a missing end is plain Crystal, without ECR tags.
    let unclosed = TEMPLATE.strip_suffix("end").unwrap();
    s.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":LIST,"version":3},"contentChanges":[{"text":unclosed}]
    }}));
    let problems = diagnostics(&mut s, LIST);
    assert_eq!(problems.as_array().unwrap().len(), 1, "{problems}");
    let actions = s
        .request(json!({"id":1,"method":"textDocument/codeAction","params":{
            "textDocument":{"uri":LIST},"range":problems[0]["range"],
            "context":{"diagnostics":problems}
        }}))
        .unwrap()["result"]
        .take();
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"], "end\n", "{actions}");
}

#[test]
fn partials_open_the_file_they_name() {
    let mut s = project();
    let text = r#"json.partial! "notes/partials/note", note: notes.first
json.author do |json|
  json.partial!("notes/partials/note.jbuilder", note: 1)
end
json.partial! "notes/partials/missing"
json.partial! "notes/partials/#{notes}"
json.set! "notes/partials/note", 1
openapi do
  partial "notes/partials/note"
end"#;
    open(&mut s, LIST, text);
    // The call, both ends of the path and the text between them.
    for (line, col) in [
        (0, 6),
        (0, 15),
        (0, 22),
        (0, 34),
        (2, 9),
        (2, 30),
        (8, 4),
        (8, 14),
    ] {
        assert_eq!(
            target(&mut s, LIST, line, col),
            (PARTIAL.into(), 0),
            "{line}:{col}"
        );
    }
    for (line, col) in [(4, 20), (5, 20), (6, 15)] {
        let result = at(&mut s, LIST, "definition", line, col);
        assert!(!result.to_string().contains("partials"), "{line}: {result}");
    }
    // The locals still go to their own definitions.
    assert_eq!(target(&mut s, LIST, 0, 46), (NOTES.into(), 9));
}
