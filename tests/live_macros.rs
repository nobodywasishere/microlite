use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";
const MODEL: &str = "file:///app/model.cr";
const LIB: &str = "file:///app/lib.cr";

fn request(s: &mut Server, method: &str, params: Value) -> Value {
    let r = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(r.get("error").is_none(), "{method}: {r}");
    r["result"].clone()
}

fn open(s: &mut Server, uri: &str, text: &str) {
    request(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"text":text,"version":1}}),
    );
}

fn change(s: &mut Server, uri: &str, version: usize, text: &str) {
    request(
        s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}),
    );
}

fn workspace(lib: &str, model: &str, body: &str) -> Server {
    let mut s = Server::default();
    request(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr","flags":["preview"]}]}}]}),
    );
    for (uri, text) in [(LIB, lib), (MODEL, model)] {
        request(&mut s, "microlite/file", json!({"uri":uri,"text":text}));
    }
    open(&mut s, MAIN, &format!("require \"./model\"\n{body}\n"));
    s
}

fn query(s: &mut Server, method: &str, line: u32, col: u32) -> Value {
    request(
        s,
        &format!("textDocument/{method}"),
        json!({"textDocument":{"uri":MAIN},"position":{"line":line,"character":col},"context":{"includeDeclaration":false}}),
    )
}
fn def(s: &mut Server, line: u32, col: u32) -> Value {
    query(s, "definition", line, col)
}

const EMIT: &str = r#"macro expose(*names, type = Int32)
  {% for name in names %}
    # Looks up a {{ name.id }}.
    def self.{{ name.id }}_score(count : Int32) : {{ type }}
      count
    end
  {% end %}
end"#;
const USE: &str = "require \"./lib\"\nclass Scores\n  \"💎\"; expose :first, :second\nend\n";

#[test]
fn generated_members_use_the_real_utf16_call_and_normal_editor_queries() {
    let mut s = workspace(
        EMIT,
        USE,
        "def report\n  Scores.first_score(2)\n  Scores.second_score(3)\n  Scores.first_score(4)\nend\nScores.",
    );
    let hits = def(&mut s, 2, 12);
    assert_eq!(
        hits,
        json!([{"uri":MODEL,"range":{"start":{"line":2,"character":8},"end":{"line":2,"character":14}}}])
    );
    let hover = query(&mut s, "hover", 2, 12);
    assert!(
        hover.to_string().contains("Looks up a first.") && hover.to_string().contains("Int32"),
        "{hover}"
    );
    let items = query(&mut s, "completion", 6, 7);
    for name in ["first_score", "second_score"] {
        assert!(
            items.as_array().unwrap().iter().any(|i| i["label"] == name),
            "{items}"
        );
    }
    let sig = query(&mut s, "signatureHelp", 2, 21);
    assert!(sig.to_string().contains("count : Int32"), "{sig}");
    let refs = query(&mut s, "references", 2, 12);
    let lines = refs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["range"]["start"]["line"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(lines, [2, 4], "{refs}");
    let rename=s.request(json!({"id":2,"method":"textDocument/rename","params":{"textDocument":{"uri":MAIN},"position":{"line":2,"character":12},"newName":"cost"}})).unwrap();
    assert!(
        rename["error"]["message"]
            .as_str()
            .unwrap()
            .contains("generated"),
        "{rename}"
    );
}

#[test]
fn verbatim_guard_arms_preserve_definition_spans_but_still_reject_rename() {
    let model = r#"class Scores
  {% unless compare_versions(Crystal::VERSION, "2.0.0") >= 0 %}
    def self.first; end
    def self.second; end
  {% end %}
  "💎"; {% if flag?(:skip) %}def self.hidden; end{% else %}def self.third; end{% end %}
  {% if flag?(:preview) %}def self.{{ :fourth.id }}; end{% end %}
end"#
        .replace('\n', "\r\n");
    let mut s = workspace(
        "",
        &model,
        "Scores.first\nScores.second\nScores.third\nScores.fourth",
    );
    for (call, line, token) in [
        (1, 2, "first"),
        (2, 3, "second"),
        (3, 5, "third"),
        (4, 6, "{%"),
    ] {
        let source = model.lines().nth(line).unwrap();
        let start = source.split_once(token).unwrap().0.encode_utf16().count();
        assert_eq!(
            def(&mut s, call, 9),
            json!([{"uri":MODEL,"range":{
                "start":{"line":line,"character":start},
                "end":{"line":line,"character":start + token.len()}
            }}]),
            "{token}"
        );
    }
    let rename = s
        .request(json!({"id":2,"method":"textDocument/rename","params":{
            "textDocument":{"uri":MAIN},"position":{"line":1,"character":9},"newName":"cost"
        }}))
        .unwrap();
    assert!(
        rename["error"]["message"]
            .as_str()
            .unwrap()
            .contains("generated"),
        "{rename}"
    );
}

#[test]
fn changing_dependencies_and_broken_invocations_never_leave_stale_declarations() {
    let mut s = workspace(
        EMIT,
        USE,
        "Scores.first_score(1)\nScores.first_rank(1)\nScores.last_rank(1)",
    );
    assert_eq!(def(&mut s, 1, 10)[0]["uri"], MODEL);
    open(&mut s, LIB, &EMIT.replace("_score", "_rank"));
    assert_eq!(def(&mut s, 1, 10), json!([]));
    assert_eq!(def(&mut s, 2, 10)[0]["uri"], MODEL);
    open(&mut s, MODEL, &USE.replace(":first", ":last"));
    assert_eq!(def(&mut s, 2, 10), json!([]));
    assert_eq!(def(&mut s, 3, 10)[0]["uri"], MODEL);
    change(
        &mut s,
        MODEL,
        2,
        &USE.replace("expose :first, :second", "expose(:last,"),
    );
    assert_eq!(def(&mut s, 3, 10), json!([]));
    request(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":MODEL}}),
    );
    assert_eq!(def(&mut s, 2, 10)[0]["uri"], MODEL);
    change(&mut s, LIB, 2, "macro expose(*names)\n {% if %}");
    assert_eq!(def(&mut s, 2, 10), json!([]));
    request(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":LIB}}),
    );
    assert_eq!(def(&mut s, 1, 10)[0]["uri"], MODEL);
    change(&mut s, MAIN, 2, "Scores.first_score(1)");
    assert_eq!(def(&mut s, 0, 10), json!([]));
}

#[test]
fn hooks_and_reflection_observe_the_host_and_finished_sees_later_members() {
    let lib = r#"annotation Mark
end
module Feature
  macro included
    def self.{{ @type.name.id.underscore }}_active : Bool; true; end
  end
end"#;
    let model = r#"require "./lib"
class Scores
  include Feature
  macro finished
    {% for m in @type.methods %}
      {% if tag = m.annotation(Mark) %}
        def {{ tag[:as].id }}({{m.args.first}}) : {{m.return_type}}; end
      {% end %}
    {% end %}
  end
  @[Mark(as: "rank")]
  def score(count : Int32) : String; "ok"; end
end"#;
    let mut s = workspace(lib, model, "Scores.scores_active\nScores.new.rank(1)");
    assert_eq!(def(&mut s, 1, 10)[0]["range"]["start"]["line"], 2);
    assert_eq!(def(&mut s, 2, 13)[0]["range"]["start"]["line"], 3);
    let hover = query(&mut s, "hover", 2, 13);
    assert!(
        hover
            .to_string()
            .contains("def rank(count : Int32) : String"),
        "{hover}"
    );
}

#[test]
fn nested_expansions_follow_aliases_flags_and_constants_in_the_callers_scope() {
    let lib = r#"module Generator
  macro emit(name)
    def self.{{name.id}}; 1; end
  end
end
alias Tools = Generator
macro declare(names)
  {% for name in names.resolve %}
    Tools.emit {{name}}
  {% end %}
end"#;
    let model = r#"require "./lib"
class Scores
  NAMES = [:price, :weight]
  {% if flag?(:preview) %}
    declare NAMES
  {% else %}
    def self.other; end
  {% end %}
end"#;
    let mut s = workspace(lib, model, "Scores.price\nScores.weight\nScores.other");
    for line in [1, 2] {
        assert_eq!(def(&mut s, line, 9)[0]["range"]["start"]["line"], 3);
    }
    assert_eq!(def(&mut s, 3, 9), json!([]));
}

#[test]
fn recursion_unknown_host_operations_and_bad_output_are_isolated() {
    for bad in [
        r#"{{ run("other.cr") }}"#,
        r#"{{ env("SECRET") }}"#,
        r#"{{ read_file("secret") }}"#,
        r#"{{ "def invalid(".id }}"#,
    ] {
        let lib = format!(
            "macro invalid\n  def self.leaked; end\n  {bad}\nend\nmacro again\n  repeat_me\nend\nmacro repeat_me\n  again\nend\n{EMIT}"
        );
        let model = "require \"./lib\"\nclass Scores\n  invalid\n  again\n  expose :first\nend";
        let mut s = workspace(&lib, model, "Scores.leaked\nScores.first_score(1)");
        assert_eq!(def(&mut s, 1, 10), json!([]), "{bad}");
        assert_eq!(def(&mut s, 2, 10)[0]["uri"], MODEL, "{bad}");
    }
}

#[test]
fn pending_saved_build_cannot_shadow_an_edit_in_a_different_file() {
    let mut s = workspace(EMIT, USE, "Scores.first_score(1)\nScores.first_rank(1)");
    let root = "file:///app";
    let ticket = request(&mut s, "microlite/beginExpansions", json!({"rootUri":root}));
    open(&mut s, LIB, &EMIT.replace("_score", "_rank"));
    assert_eq!(
        request(
            &mut s,
            "microlite/expansions",
            json!({"rootUri":root,"ticket":ticket,"records":[
                [MODEL,3,8,"Scores","def self.first_score(count : Int32) : Int32; end"]
            ]})
        ),
        true
    );
    assert_eq!(def(&mut s, 1, 10), json!([]));
    assert_eq!(def(&mut s, 2, 10)[0]["uri"], MODEL);
    change(&mut s, LIB, 2, "# removed");
    assert_eq!(def(&mut s, 1, 10), json!([]));
    assert_eq!(def(&mut s, 2, 10), json!([]));
    change(&mut s, LIB, 3, EMIT);
    assert_eq!(def(&mut s, 1, 10)[0]["uri"], MODEL);
    assert_eq!(def(&mut s, 2, 10), json!([]));
}

#[test]
fn inspect_a_block_as_syntax_and_generate_typed_properties_from_a_table() {
    let lib = r##"module Schema
  macro fields(&block)
    {%
      calls = block.body.is_a?(Expressions) ? block.body.expressions : [block.body]
      saved = {} of MacroId => String
      types = [String, Bool]
      types[1] = Int32
      names = calls.map do |c|
        c.raise("Bad field") unless c.name =~ /\A[a-z_][a-z0-9_]*\z/
        type = c.args.first.is_a?(StringLiteral) ? types[0] : types[1]
        saved[c.name] = type.stringify if type <= parse_type("Int32 | String | Nil").resolve
        {key: c.name}
      end
    %}
    {% for field in names.reject(&.[:key].== "hidden".id) %}
      property {{ field[:key] }} : {{ saved[field[:key]].id }}
    {% end %}
  end
end"##;
    let model = r#"require "./lib"
class Row
  include Schema
  fields do
    title "first"
    score 5
    hidden 3
  end
end
class Single
  include Schema
  fields { entry 2 }
end"#;
    let mut s = workspace(
        lib,
        model,
        "Row.new.title\nRow.new.score\nRow.new.hidden\nSingle.new.entry",
    );
    for (line, col, sig) in [
        (1, 10, "def title : String"),
        (2, 10, "def score : Int32"),
        (4, 13, "def entry : Int32"),
    ] {
        let h = query(&mut s, "hover", line, col);
        assert_eq!(h["contents"]["value"], sig, "{h}");
        assert_eq!(def(&mut s, line, col)[0]["uri"], MODEL);
    }
    assert_eq!(def(&mut s, 3, 10), json!([]));
}

#[test]
fn cached_sdk_macros_follow_each_targets_flags_and_the_unsaved_sdk() {
    let mut s = Server::default();
    request(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[
            {"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr","flags":["preview"]}]}},
            {"uri":"file:///other"}
        ]}),
    );
    let sdk = "file:///sdk/prelude.cr";
    let source = r#"class Library
  {% if flag?(:preview) %}
    def self.preview; end
  {% else %}
    def self.release; end
  {% end %}
end
macro describe(name)
  def self.{{ name.id }}; end
end"#;
    request(
        &mut s,
        "microlite/stdlib",
        json!({"rootUri":"file:///sdk","uri":sdk,"text":source}),
    );
    let other = "file:///other/main.cr";
    for uri in [MAIN, other] {
        open(
            &mut s,
            uri,
            "Library.preview\nLibrary.release\nclass Model\n  describe :first\nend\nModel.first",
        );
    }
    let target = |s: &mut Server, uri: &str, line: u32| {
        request(
            s,
            "textDocument/definition",
            json!({"textDocument":{"uri":uri},"position":{"line":line,"character":9}}),
        )[0]["uri"]
            .clone()
    };
    assert_eq!(target(&mut s, MAIN, 0), sdk);
    assert_eq!(target(&mut s, MAIN, 5), MAIN);
    assert_eq!(target(&mut s, other, 0), Value::Null);
    assert_eq!(target(&mut s, other, 1), sdk);
    assert_eq!(target(&mut s, MAIN, 1), Value::Null);
    open(&mut s, sdk, &source.replace("self.preview", "self.changed"));
    assert_eq!(target(&mut s, MAIN, 0), Value::Null);
    request(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":sdk}}),
    );
    assert_eq!(target(&mut s, MAIN, 0), sdk);
}

#[test]
fn superclass_and_extension_hooks_generate_in_the_new_type() {
    let lib = r#"module Records
  class Root
    macro inherited
      def self.{{ @type.name.split("::").last.underscore.id }}_root : String; ""; end
    end
  end
  class Base < Root
    macro inherited
      def self.from_base : Bool; true; end
    end
  end
  module Methods
    macro extended
      def self.extra : Int32; 1; end
    end
  end
end"#;
    let model = "require \"./lib\"\nclass Record < Records::Base\n  extend Records::Methods\nend";
    let mut s = workspace(
        lib,
        model,
        "Record.record_root\nRecord.from_base\nRecord.extra\nRecords::Root.from_base",
    );
    for (line, target) in [(1, 1), (2, 1), (3, 2)] {
        let hit = def(&mut s, line, 9);
        assert_eq!(hit[0]["uri"], MODEL, "{line} {hit}");
        assert_eq!(hit[0]["range"]["start"]["line"], target);
    }
    assert_eq!(def(&mut s, 4, 17), json!([]));
}

#[test]
fn editing_only_a_method_body_refreshes_the_source_beneath_generated_members() {
    let model = format!("{USE}class Scores\n  def self.sample\n    1\n  end\nend\n");
    let mut s = workspace(EMIT, &model, "Scores.first_score(1)\nScores.sample.upcase");
    open(&mut s, MODEL, &model);
    open(
        &mut s,
        "file:///app/extra.cr",
        "class String\n  def upcase; self; end\nend",
    );
    change(
        &mut s,
        MAIN,
        2,
        "require \"./model\"\nScores.first_score(1)\nScores.sample.upcase\nrequire \"./extra\"\n",
    );
    assert_eq!(def(&mut s, 1, 10)[0]["uri"], MODEL);
    assert_eq!(def(&mut s, 2, 16), json!([]));
    change(&mut s, MODEL, 2, &model.replace("    1", "    \"a\""));
    assert_eq!(def(&mut s, 2, 16)[0]["uri"], "file:///app/extra.cr");
    assert_eq!(def(&mut s, 1, 10)[0]["uri"], MODEL);
}
