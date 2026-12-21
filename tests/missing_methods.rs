//! Each fixture is a separate Crystal 1.22.3 --no-codegen program.
//! This suite tests name existence only. Other compiler errors do not
//! establish absence, and uncalled bodies are checked independently.
use microlite::{InputState, MacroAction, Server};
use serde_json::{Value, json};

const ROOT: &str = "file:///app";
const MAIN: &str = "file:///app/src/main.cr";
const SDK: &str = r#"
class Object
  macro forward_missing_to(delegate)
    macro method_missing(call)
      {{delegate}}.\{{call}}
    end
  end
end
class Class; def name; end; end
class Reference; end
struct Value; end
struct Number; end
struct Int; end
struct Int32; end
struct Bool; end
struct Nil; end
class String
  def size; 1; end
  def starts_with?(text : String); true; end
end
"#;

fn request(s: &mut Server, method: &str, params: Value) -> Value {
    let r = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(r.get("error").is_none(), "{method}: {r}");
    r["result"].clone()
}

fn project() -> Server {
    let mut s = Server::default();
    request(
        &mut s,
        "initialize",
        json!({
        "microliteHost":{"platform":"darwin","arch":"arm64"},
        "workspaceFolders":[{"uri":ROOT,"microlite":{"entrypoints":[
         {"path":"src/main.cr","name":"regular"},
         {"path":"src/main.cr","name":"feature","flags":["feature"]}
        ]}}]}),
    );
    s
}

fn sdk(s: &mut Server, name: &str, text: &str) {
    s.index_stdlib(
        &format!("file:///sdk/{name}.cr"),
        Some(text),
        Some("file:///sdk"),
    );
}
fn open(s: &mut Server, uri: &str, text: &str) {
    request(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"text":text,"version":1}}),
    );
}
fn report(s: &mut Server) -> Vec<Value> {
    report_at(s, MAIN)
}
fn report_at(s: &mut Server, uri: &str) -> Vec<Value> {
    let r = request(
        s,
        "textDocument/diagnostic",
        json!({"textDocument":{"uri":uri}}),
    );
    r["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "undefined-method")
        .cloned()
        .collect()
}
fn ready(text: &str) -> Server {
    let mut s = project();
    sdk(&mut s, "prelude", SDK);
    open(&mut s, MAIN, text);
    s
}

#[test]
fn compiler_cases() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/missing_methods.json")).unwrap();
    let mut failures = vec![];
    for c in cases {
        let mut s = project();
        sdk(&mut s, "prelude", SDK);
        for (path, source) in c["files"].as_object().unwrap() {
            if path != "src/main.cr" && path.ends_with(".cr") {
                s.index_source(
                    &format!("{ROOT}/{path}"),
                    Some(source.as_str().unwrap()),
                    None,
                );
            }
        }
        let source = c["files"]["src/main.cr"].as_str().unwrap();
        open(&mut s, MAIN, source);
        let errors = report(&mut s);
        let expected = c["undefined"].as_str();
        if errors.len() != usize::from(expected.is_some())
            || expected.is_some_and(|name| {
                let start = &errors[0]["range"]["start"];
                let end = &errors[0]["range"]["end"];
                let line = source
                    .lines()
                    .nth(start["line"].as_u64().unwrap() as usize)
                    .unwrap();
                &line[start["character"].as_u64().unwrap() as usize
                    ..end["character"].as_u64().unwrap() as usize]
                    != name
            })
        {
            failures.push(format!("{} expected {expected:?}, got {errors:?}", c["id"]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn points_at_the_utf16_method_token() {
    let mut s = ready("\"🫖\".szie");
    let errors = report(&mut s);
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0]["range"],
        json!({"start":{"line":0,"character":5},"end":{"line":0,"character":9}})
    );
    assert_eq!(errors[0]["message"], "Undefined method 'szie' for String");
}

fn edit(s: &mut Server, uri: &str, version: i32, text: &str) {
    request(
        s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}),
    );
}
fn expect(s: &mut Server, messages: &[&str]) {
    let issues = report(s);
    let found = issues
        .iter()
        .map(|item| item["message"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(found, messages);
}

#[test]
fn dependencies_indexing_and_switches_invalidate_absence() {
    let source = "require \"./extension\"\n\"tea\".drink";
    let dep = "file:///app/src/extension.cr";
    let mut s = ready(source);
    let missing = ["Undefined method 'drink' for String"];
    expect(&mut s, &[]);
    open(&mut s, dep, "");
    expect(&mut s, &missing);
    s.begin_indexing();
    expect(&mut s, &[]);
    s.finish_indexing(true);
    expect(&mut s, &missing);
    edit(&mut s, dep, 2, "class String; def drink; end; end");
    expect(&mut s, &[]);
    edit(&mut s, dep, 3, "");
    expect(&mut s, &missing);
    edit(&mut s, dep, 4, "class String; def dr");
    expect(&mut s, &[]);
    edit(
        &mut s,
        dep,
        5,
        "{% if flag?(:feature) %}\nclass String; def drink; end; end\n{% end %}",
    );
    expect(&mut s, &missing);
    for (name, absent) in [("feature", false), ("regular", true)] {
        request(
            &mut s,
            "microlite/selectEntrypoint",
            json!({"rootUri":ROOT,"name":name}),
        );
        assert_eq!(report(&mut s).len(), usize::from(absent));
    }
    request(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":dep}}),
    );
    expect(&mut s, &[]);
}

#[test]
fn a_complete_program_and_sdk_are_required() {
    let mut s = project();
    open(&mut s, MAIN, "\"tea\".drink");
    expect(&mut s, &[]);
    sdk(&mut s, "string", SDK);
    expect(&mut s, &[]);
    sdk(&mut s, "prelude", "require \"string\"\nrequire \"support\"");
    expect(&mut s, &[]);
    sdk(&mut s, "support", "");
    expect(&mut s, &["Undefined method 'drink' for String"]);
    let other = "file:///app/src/leaf.cr";
    open(&mut s, other, "\"tea\".drink");
    let errors = report_at(&mut s, other);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["message"], "Undefined method 'drink' for String");
}

#[test]
fn standalone_files_use_their_own_program_with_or_without_a_workspace() {
    for folders in [
        json!([]),
        json!([{"uri":ROOT}]),
        json!([{"uri":"file:///elsewhere"}]),
    ] {
        let mut s = Server::default();
        request(
            &mut s,
            "initialize",
            json!({
                "microliteHost":{"platform":"linux","arch":"x64"}, "workspaceFolders":folders
            }),
        );
        sdk(&mut s, "prelude", SDK);
        let uri = "file:///app/test.cr";
        open(&mut s, uri, "foo = 1\nfoo.meow");
        let hover = request(
            &mut s,
            "textDocument/hover",
            json!({
                "textDocument":{"uri":uri}, "position":{"line":1,"character":1}
            }),
        );
        assert_eq!(hover["contents"]["value"], "foo : Int32");
        let errors = report_at(&mut s, uri);
        assert_eq!(errors.len(), 1, "{folders}");
        assert_eq!(errors[0]["message"], "Undefined method 'meow' for Int32");
        assert_eq!(
            errors[0]["range"],
            json!({"start":{"line":1,"character":4},"end":{"line":1,"character":8}})
        );
    }
}

#[test]
fn only_the_selected_program_contributes_methods_and_import_gaps() {
    let mut s = Server::default();
    request(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":ROOT}]}),
    );
    sdk(&mut s, "prelude", SDK);
    let patch = "file:///app/src/patch.cr";
    let lib = "file:///app/src/app.cr";
    let leaf = "file:///app/src/leaf.cr";
    let script = "file:///app/test.cr";
    let spec = "file:///app/spec/app_spec.cr";
    open(&mut s, MAIN, "require \"./missing\"");
    open(&mut s, patch, "struct Int32; def meow; end; end");
    open(&mut s, lib, "require \"./patch\"\nrequire \"./leaf\"");
    open(&mut s, leaf, "1.meow\n1.other");
    open(&mut s, script, "1.meow");
    open(&mut s, spec, "require \"./spec_helper\"\n1.meow\n1.other");
    let messages = |s: &mut Server, uri| {
        report_at(s, uri)
            .iter()
            .map(|d| d["message"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let meow = "Undefined method 'meow' for Int32";
    let other = "Undefined method 'other' for Int32";
    assert_eq!(messages(&mut s, leaf), [other]);
    assert_eq!(messages(&mut s, script), [meow]);
    assert!(messages(&mut s, spec).is_empty());
    open(
        &mut s,
        "file:///app/spec/spec_helper.cr",
        "require \"../src/app\"",
    );
    assert_eq!(messages(&mut s, spec), [other]);
    edit(&mut s, lib, 2, "require \"./leaf\"");
    assert_eq!(messages(&mut s, leaf), [meow, other]);
    assert_eq!(messages(&mut s, spec), [meow, other]);
    edit(&mut s, MAIN, 2, "require \"./missing\"\nrequire \"./leaf\"");
    assert!(messages(&mut s, leaf).is_empty());
    assert_eq!(messages(&mut s, script), [meow]);
}

#[test]
fn standalone_requires_and_macro_effects_must_be_accounted_for() {
    let mut s = Server::default();
    let uri = "file:///app/test.cr";
    let patch = "file:///app/patch.cr";
    open(&mut s, uri, "require \"./patch\"\n1.meow");
    open(&mut s, patch, "");
    sdk(&mut s, "prelude", "require \"support\"");
    assert!(report_at(&mut s, uri).is_empty());
    sdk(&mut s, "support", SDK);
    assert_eq!(report_at(&mut s, uri).len(), 1);
    for (i, source) in [
        "require \"./missing\"",
        "struct Int32; def meow; end; end",
        "struct Int32; def me",
        "struct Int32; {% if env(\"FEATURE\") %}def meow; end{% end %}; end",
        "{{ read_file(\"methods.cr\").id }}",
    ]
    .iter()
    .enumerate()
    {
        edit(&mut s, patch, i as i32 + 2, source);
        assert!(report_at(&mut s, uri).is_empty(), "{source}");
    }
    edit(&mut s, patch, 7, "struct Int32; def purr; end; end");
    assert_eq!(report_at(&mut s, uri).len(), 1);
}

#[test]
fn a_script_inherits_target_flags_but_only_its_own_imports() {
    let mut s = ready("struct Int32; def meow; end; end");
    let uri = "file:///app/script.cr";
    open(
        &mut s,
        uri,
        "{% if flag?(:feature) %}\nrequire \"./extra\"\n{% end %}\n1.meow",
    );
    open(
        &mut s,
        "file:///app/extra.cr",
        "struct Int32; def meow; end; end",
    );
    for (name, count) in [("regular", 1), ("feature", 0), ("regular", 1)] {
        request(
            &mut s,
            "microlite/selectEntrypoint",
            json!({"rootUri":ROOT,"name":name}),
        );
        assert_eq!(report_at(&mut s, uri).len(), count, "{name}");
    }
}

#[test]
fn malformed_project_settings_do_not_establish_a_target() {
    let mut s = Server::default();
    request(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{
            "uri":ROOT,"microlite":{"entrypoints":[{"path":"../app.cr"}]}
        }]}),
    );
    sdk(&mut s, "prelude", SDK);
    open(&mut s, MAIN, "1.meow");
    expect(&mut s, &[]);
}

#[test]
fn standalone_fallback_does_not_treat_sdk_fragments_as_scripts() {
    let mut s = Server::default();
    sdk(&mut s, "prelude", SDK);
    let uri = "file:///sdk/part.cr";
    open(&mut s, uri, "1.meow");
    assert!(report_at(&mut s, uri).is_empty());
}

#[test]
fn unresolved_ancestors_and_macro_effects_are_scoped() {
    for header in [
        "class Kettle < Unknown; end",
        "class Kettle; include Unknown; end",
        "class Kettle; {% if env(\"FEATURE\") %}def pour; end{% end %}; end",
        "class Kettle; private def pour; end; end",
        "class Kettle; protected def pour; end; end",
    ] {
        let mut s = ready(&format!("{header}\nKettle.new.pour\n\"tea\".drink"));
        expect(&mut s, &["Undefined method 'drink' for String"]);
    }
    let mut s =
        ready("{% if env(\"FEATURE\") %}\nrequire \"./other\"\n{% end %}\n\"tea\".drink\n1.drink");
    expect(&mut s, &[]);
    open(
        &mut s,
        "file:///app/src/other.cr",
        "class String; def drink; end; end",
    );
    expect(&mut s, &["Undefined method 'drink' for Int32"]);
}

#[test]
fn metaclasses_and_constructed_locals_require_an_exact_receiver() {
    let mut s = ready(
        "module M; def brew; end; end\nclass Tea; extend M; def initialize(k : String); end; end\nTea.brew\nTea.other\ntea = Tea.new(\"black\")\ntea.brew\nTea.new(1).bad",
    );
    expect(
        &mut s,
        &[
            "Undefined method 'other' for Tea.class",
            "Undefined method 'brew' for Tea",
        ],
    );
    for source in [
        "class Tea; end\nv = Tea.new\nv.drink if v.responds_to?(:drink)",
        "class Tea; end\nv = Tea.new\nif v.responds_to?(:drink)\n v.drink\nend",
        "class Tea; end\nv = Tea.new\nv = \"str\" if ARGV.empty?\nv.drink",
        "class Tea; extend Unknown; end\nTea.drink",
        "class Tea; macro method_missing(c); {{read_file(\"n\")}}; end; end\nTea.new.drink",
        "def unused(t : String); t.drink; end",
        "def unused(t); t.drink; end",
        "\"tea\".",
    ] {
        let mut s = ready(source);
        assert!(report(&mut s).is_empty(), "{source}");
    }
}

#[test]
fn initialized_declarations_ground_receivers_in_scripts_and_methods() {
    let missing = ["Undefined method 'meow' for Int32"];
    for source in [
        "foo : Int32 = 1\nfoo.meow",
        "def unused\n  foo : Int32 = 1\n  foo.meow\nend",
        "if ready\n  foo : Int32 = 1\n  foo.meow\nend",
    ] {
        let mut s = ready(source);
        expect(&mut s, &missing);
    }
    let mut s = ready("class Cup; end\ncup : Cup = Cup.new\ncup.pour");
    expect(&mut s, &["Undefined method 'pour' for Cup"]);
}

#[test]
fn a_restriction_alone_cannot_prove_a_missing_method() {
    for source in [
        "foo : Int32\nfoo.meow",
        "foo : Int32 = unknown\nfoo.meow",
        "foo : String = 1\nfoo.meow",
        "foo : Int32 | String = 1\nfoo = \"tea\" if ready\nfoo.size",
        "foo : Int32 | String = 1\nconsume(foo = \"tea\")\nfoo.size",
        "foo : Int32 | String = 1\nconsume(foo = \"tea\", foo.size)",
        "foo : Int32 | String = 1\nresult = consume(foo = \"tea\")\nfoo.size",
        "foo : Int32 | String = 1\nconsume(value: (foo = \"tea\"))\nfoo.size",
        "foo : Int32 | String = 1\nbar : String = (foo = \"tea\")\nfoo.size",
        "foo : Int32 | String = 1\n(foo = \"tea\").size\nfoo.size",
        "foo : Int32 | String = 1\nitems = [(foo = \"tea\")]\nfoo.size",
        "foo : Int32 | String = 1\neach { lookup(out foo) }\nfoo.size",
        "foo : Int32 | String = 1\nlookup(out foo)\nfoo.size",
        "foo : Int32 = 1\nitems.each { |foo| foo.meow }",
        "class Cup; def self.new; other; end; end\ncup : Cup = Cup.new\ncup.pour",
    ] {
        let errors = report(&mut ready(source));
        assert!(errors.is_empty(), "{source}: {errors:?}");
    }
}

#[test]
fn typed_locals_follow_edits_to_reopenings_and_initializers() {
    let mut s = Server::default();
    sdk(&mut s, "prelude", SDK);
    let patch = "file:///app/src/patch.cr";
    open(&mut s, patch, "struct Int32; def meow; end; end");
    open(
        &mut s,
        MAIN,
        "require \"./patch\"\nfoo : Int32 = 1\nfoo.meow",
    );
    expect(&mut s, &[]);
    edit(&mut s, patch, 2, "");
    expect(&mut s, &["Undefined method 'meow' for Int32"]);
    edit(
        &mut s,
        MAIN,
        2,
        "require \"./patch\"\nfoo : Int32\nfoo.meow",
    );
    expect(&mut s, &[]);
    edit(
        &mut s,
        MAIN,
        3,
        "require \"./patch\"\nfoo : Int32 = 1\nfoo.meow",
    );
    expect(&mut s, &["Undefined method 'meow' for Int32"]);
    edit(&mut s, patch, 3, "struct Int32; def meow; end; end");
    expect(&mut s, &[]);
}

#[test]
fn narrowing_removes_only_the_guarded_union_member() {
    for (use_site, missing) in [
        ("v.size", true),
        ("v.size if v", false),
        ("v.size unless v.nil?", false),
        ("if v.is_a?(String)\n v.size\nend", false),
        ("return unless v\nv.size", false),
        ("v.size if v.responds_to?(:size)", false),
        ("if v.nil?\n v.size\nend", true),
    ] {
        for binding in ["v", "v : String?"] {
            let mut s = ready(&format!(
                "def unused\n{binding} = ARGV.empty? ? \"tea\" : nil\n{use_site}\nend"
            ));
            assert_eq!(
                report(&mut s).len(),
                usize::from(missing),
                "{binding}: {use_site}"
            );
        }
    }
}

#[test]
fn inherited_macros_and_generic_type_variables_can_supply_names() {
    for source in [
        "module M; macro brew; 1; end; end\nclass Cup; include M; end\nCup.brew",
        "module M; macro ignore; 1; end; end\nclass Cup; include M; end\nCup.ignore { 1.nonesuch }",
        "class T; end\ndef brew(x : T) forall T; T.pour; T.new.pour; end",
        "class T; end\nclass Cup(T); def brew; T.pour; T.new.pour; end; end",
        "module M; def brew; end; end\nclass Cup; {% if true %}include M{% end %}; end\nCup.new.brew",
        "module M; def brew; end; end\nclass Cup; {% if true %}extend M{% end %}; end\nCup.brew",
    ] {
        let mut s = ready(&format!("{source}\n1.nonesuch"));
        expect(&mut s, &["Undefined method 'nonesuch' for Int32"]);
    }
}

#[test]
fn conditional_imports_can_generate_reopenings() {
    let mut s = ready(
        r#"
macro add
  class String; def drink; end; end
end
{% if env("FEATURE") %}
  require "./other"
{% end %}
"tea".drink
1.drink"#,
    );
    let other = "file:///app/src/other.cr";
    open(&mut s, other, "add");
    expect(&mut s, &["Undefined method 'drink' for Int32"]);
    edit(
        &mut s,
        other,
        2,
        "macro add_any; {{ read_file(\"extra\") }}; end\nadd_any",
    );
    expect(&mut s, &[]);
}

#[test]
fn generator_snapshots_restore_and_retract_negative_evidence() {
    let mut s = ready(
        r#"class Box
  {{ run("./emit") }}
end
class Other; end
Box.new.generated
Other.new.mispeled"#,
    );
    s.index_source("file:///app/src/emit.cr", Some("puts 1"), None);
    let lines = |s: &mut Server| {
        report(s)
            .iter()
            .map(|d| d["range"]["start"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    // Raw generated source can reopen Other, too.
    assert_eq!(lines(&mut s), Vec::<u64>::new());
    let job = s.macro_requests().remove(0);
    assert!(matches!(job.action, MacroAction::Run { .. }));
    s.macro_input(job.ticket, InputState::File, Some("def other; end"));
    assert_eq!(lines(&mut s), [4, 5]);
    s.invalidate_runs("file:///app");
    // Raw generated source can reopen Other, too.
    assert_eq!(lines(&mut s), Vec::<u64>::new());
}

#[test]
fn uncertain_file_guard_leaves_unrelated_receivers_diagnosable() {
    let mut s = ready(
        r#"class Tea
  {% if file_exists?("on") %}
    def drink; end
  {% end %}
end
Tea.new.drink
"tea".spill"#,
    );
    let unrelated = "Undefined method 'spill' for String";
    expect(&mut s, &[unrelated]);
    let ticket = s.macro_requests()[0].ticket;
    for state in [
        InputState::Missing,
        InputState::File,
        InputState::Unavailable,
    ] {
        let missing = state == InputState::Missing;
        s.macro_input(ticket, state, Some(""));
        if missing {
            expect(&mut s, &["Undefined method 'drink' for Tea", unrelated]);
        } else {
            expect(&mut s, &[unrelated]);
        }
    }
}

#[test]
fn unresolved_library_version_blocks_only_affected_lookups() {
    let mut s = ready(
        r#"{% begin %}
  lib Binding
    {% version = `detect-version`.split.last.gsub(/[^0-9.]/, "") %}
    VERSION = {{ version }}
    OLD = {{ compare_versions(Binding::VERSION, "2.0.0") < 0 }}
  end
{% end %}
{% if compare_versions(Binding::VERSION, "3.0.0") > 0 %}
  @[Link(dll: {{ "library-#{Binding::VERSION.id}.dll" }})]
{% end %}
class Buffer; end
class Stream; end
{% if Binding::OLD %}
  class Buffer; def legacy; end; end
{% elsif env("MODE") %}
  {% unless env("FAST") %}
    class Stream; def modern; end; end
  {% end %}
{% end %}
Buffer.new.legacy
Stream.new.modern
"".szie
1.wrong"#,
    );
    expect(
        &mut s,
        &[
            "Undefined method 'szie' for String",
            "Undefined method 'wrong' for Int32",
        ],
    );
    // A possible declaration must never become a navigation target.
    let definitions = request(
        &mut s,
        "textDocument/definition",
        json!({
            "textDocument":{"uri":MAIN},"position":{"line":19,"character":13}
        }),
    );
    assert_eq!(definitions, json!([]));
}

#[test]
fn macro_calls_and_hooks_keep_uncertainty_on_the_types_they_can_reopen() {
    for install in [
        "macro add; class ::String; def drink; end; end; end\nmacro more; add; end\n{% if env(\"OPTION\") %}more{% end %}",
        "macro install; {% if env(\"OPTION\") %} class ::String; def drink; end; end {% end %}; end\ninstall",
        "class Tea; macro method_added(m); {% if env(\"OPTION\") %} class ::String; def drink; end; end {% end %}; end; def original; end; end",
        "module Hooks; macro included; {% if env(\"OPTION\") %} class ::String; def drink; end; end {% end %}; end; end\nclass Tea; include Hooks; end",
        "class Tea; macro install; {% if env(\"OPTION\") %} class ::String; def drink; end; end {% end %}; end; install; end",
    ] {
        let mut s = ready(&format!("{install}\n\"\".drink\n1.wrong"));
        expect(&mut s, &["Undefined method 'wrong' for Int32"]);
    }
}

#[test]
fn optional_imports_can_mix_with_declarations_and_form_cycles() {
    let mut s = ready(
        r#"class Tea; end
{% if env("CONFIG") %}
  require "./optional"
  class Tea; def drink; end; end
{% end %}
Tea.new.drink
"".drink
1.wrong"#,
    );
    let optional = "file:///app/src/optional.cr";
    let child = "file:///app/src/child.cr";
    open(
        &mut s,
        optional,
        "{% if file_exists?(\"flag\") %}\nrequire \"./child\"\n{% end %}",
    );
    // A missing destination could still declare anything.
    expect(&mut s, &[]);
    open(
        &mut s,
        child,
        "require \"./optional\"\nclass String; def drink; end; end",
    );
    expect(&mut s, &["Undefined method 'wrong' for Int32"]);
    assert!(s.macro_requests().is_empty());
    edit(&mut s, child, 2, "require \"./optional\"");
    expect(
        &mut s,
        &[
            "Undefined method 'drink' for String",
            "Undefined method 'wrong' for Int32",
        ],
    );
}

#[test]
fn untrusted_source_splices_and_macro_calls_still_have_unbounded_effects() {
    for splice in [
        "{{ run(\"./make\") }}",
        "{{ `generate` }}",
        "{{ env(\"DECLARATIONS\").id }}",
        "{% declarations = read_file(\"generated\").id %}{{ declarations }}",
        "install",
    ] {
        let mut s = ready(&format!(
            "macro install; {{{{ run(\"./make\") }}}}; end\n{{% if env(\"OPTION\") %}}\nclass Packet\n{splice}\nend\n{{% end %}}\n1.wrong"
        ));
        expect(&mut s, &[]);
        assert!(s.macro_requests().is_empty());
    }
}

#[test]
fn possible_methods_trigger_method_added_hooks() {
    let mut s = ready(
        r#"
class Tea
  macro method_added(m)
    class ::String; def drink; end; end
  end
  {% if env("OPTION") %} def activate; end {% end %}
end
"".drink
1.wrong"#,
    );
    expect(&mut s, &["Undefined method 'wrong' for Int32"]);
}

#[test]
fn mutually_exclusive_imports_never_share_guard_facts() {
    let mut s = ready(
        r#"module Config; end
{% if env("OPT") %}
  require "./one"
{% else %}
  require "./two"
{% end %}
"".drink
1.wrong"#,
    );
    open(
        &mut s,
        "file:///app/src/one.cr",
        "module Config; FLAG = 1; end",
    );
    open(
        &mut s,
        "file:///app/src/two.cr",
        "{% unless Config.has_constant?(:FLAG) %}class String; def drink; end; end{% end %}",
    );
    expect(&mut s, &["Undefined method 'wrong' for Int32"]);
}

#[test]
fn reflection_cannot_assume_the_absence_of_conditional_members() {
    for (declaration, query) in [
        (
            "module Config; FLAG = 1; end",
            "Config.has_constant?(:FLAG)",
        ),
        (
            "class Tea; def activate; end; end",
            "Tea.has_method?(:activate)",
        ),
        (
            "class Tea; def activate; end; end",
            "Tea.methods.any? { |m| m.name == :activate }",
        ),
    ] {
        for optional in [false, true] {
            let body = if optional {
                "require \"./side\""
            } else {
                declaration
            };
            let mut s = ready(&format!(
                r#"module Config; end
class Tea; end
{{% if env("OPT") %}}
{body}
{{% end %}}
{{% if {query} %}}class String; def drink; end; end{{% end %}}
"".drink
1.wrong"#
            ));
            if optional {
                open(&mut s, "file:///app/src/side.cr", declaration);
            }
            expect(&mut s, &["Undefined method 'wrong' for Int32"]);
        }
    }
}

#[test]
fn a_safe_first_assignment_cannot_validate_a_raw_second_splice() {
    let mut s = ready(
        r#"{% begin %}
  {% first, code = 1, env("EXTRA").id %}
  {{ code }}
{% end %}
1.wrong"#,
    );
    expect(&mut s, &[]);
}

#[test]
fn optional_constant_can_enable_each_literal_loop_row() {
    let mut s = ready(
        r#"module Feature; end
class Tea; end
class Cup; end
{% if env("CONFIG") %} module Feature; ENABLED = 1; end {% end %}
{% for name in %w(Tea Cup) %}
  {% if Feature.has_constant?(:ENABLED) %}
    class {{name.id}}; def pour; end; end
  {% end %}
{% end %}
Tea.new.pour
Cup.new.pour
1.wrong"#,
    );
    expect(&mut s, &["Undefined method 'wrong' for Int32"]);
}

#[test]
fn an_unknown_inner_guard_only_opens_the_types_it_could_change() {
    let mut s = Server::default();
    sdk(&mut s, "prelude", SDK);
    let uri = "file:///app/script.cr";
    let source = r#"{% unless false %}
  {% for owner in [Int32, Bool] %}
    struct {{ owner.id }}
      def stable; end
    end
  {% end %}
  {% if env("OPTION") %}
    class String; def maybe; end; end
  {% else %}
    struct Bool; def maybe; end; end
  {% end %}
{% end %}
1.stable
1.missing
true.maybe
"tea".maybe"#;
    open(&mut s, uri, source);
    let errors = report_at(&mut s, uri);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["message"], "Undefined method 'missing' for Int32");
    let splice = source.replace(
        "class String; def maybe; end; end",
        r#"{{ read_file("more.cr").id }}"#,
    );
    edit(&mut s, uri, 2, &splice);
    assert!(report_at(&mut s, uri).is_empty());
}

#[test]
fn editing_a_call_after_a_long_body_checks_the_changed_expression_first() {
    let mut s = Server::default();
    sdk(&mut s, "prelude", SDK);
    let uri = "file:///app/test.cr";
    let source = "\"ok\".size\n".repeat(350);
    open(&mut s, uri, &source);
    assert!(report_at(&mut s, uri).is_empty());
    for (version, suffix, expected) in [
        (2, "\"ok\".size", 0),
        (3, "\"ok\".szie", 1),
        (4, "", 0),
        (5, "\n  \"ok\".szie\n", 1),
    ] {
        edit(&mut s, uri, version, &format!("{source}{suffix}"));
        let errors = report_at(&mut s, uri);
        assert_eq!(errors.len(), expected, "{suffix:?}: {errors:?}");
    }
}

#[test]
fn returns_in_prior_declarations_do_not_hide_reachable_script_errors() {
    let methods: String = (0..100)
        .map(|i| format!("def value_{i}; return {i}; end\n"))
        .collect();
    let mut s = Server::default();
    sdk(&mut s, "prelude", SDK);
    let uri = "file:///app/script.cr";
    let source = format!("module Values\n{methods}end\n");
    open(&mut s, uri, &source);
    for (version, code, count) in [
        (2, "\n  1.meow", 1),
        (3, "raise \"stopped\"\n1.meow", 0),
        (4, "foo : Int32 = 1\nfoo.meow", 1),
    ] {
        edit(&mut s, uri, version, &format!("{source}{code}"));
        let errors = report_at(&mut s, uri);
        assert_eq!(errors.len(), count, "{code}: {errors:?}");
    }
}

#[test]
fn unchanged_value_parameters_prove_a_receiver_without_call_sites() {
    for (declaration, parameter, ty) in [
        ("", "v : Int32", "Int32"),
        ("struct Point; end", "v : Point", "Point"),
        (
            "abstract struct Enum; end\nenum Color; Blue; end",
            "v : Color",
            "Color",
        ),
        ("struct Tuple; end", "*v : String", "Tuple"),
        ("struct NamedTuple; end", "**v", "NamedTuple"),
    ] {
        for calls in ["", "\nf(unknown)"] {
            let mut s = ready(&format!(
                "{declaration}\ndef f({parameter})\n  v.unknown_member\nend{calls}"
            ));
            expect(
                &mut s,
                &[&format!("Undefined method 'unknown_member' for {ty}")],
            );
        }
    }
}

#[test]
fn parameter_absence_requires_a_closed_type_and_an_unchanged_binding() {
    for source in [
        "def f(v); v.meow; end\nf(1)",
        "def f(v = 1); v.meow; end",
        "class Base; end\nclass Child < Base; def meow; end; end\ndef f(v : Base); v.meow; end",
        "abstract struct Base; end\nstruct Point < Base; def meow; end; end\ndef f(v : Base); v.meow; end",
        "struct Point; end\nstruct Point; def meow; end; end\ndef f(v : Point); v.meow; end",
        "struct Point; end\nclass Box(Point); def f(v : Point); v.meow; end; end",
        "struct Point; end\ndef f(v : Point) forall Point; v.meow; end",
        "def f(v : Int32); v = unknown if cond; v.meow; end",
        "def f(v : Int32); g(out v); v.meow; end",
        "def f(v : Int32); each { |v| v.meow }; end",
        "def f(v : Int32 | String); v.meow; end",
        "def f(v : Int32?); v.meow; end",
        "struct Tuple; def meow; end; end\ndef f(*v); v.meow; end",
        "struct Tuple; end\ndef f(*v); v = other; v.meow; end",
        "struct Point; macro method_missing(call); end; end\ndef f(v : Point); v.meow; end",
        "require \"./missing\"\ndef f(v : Int32); v.meow; end",
    ] {
        let errors = report(&mut ready(source));
        assert!(errors.is_empty(), "{source}: {errors:?}");
    }
}

fn type_warnings(s: &mut Server, uri: &str) -> Vec<Value> {
    request(
        s,
        "textDocument/diagnostic",
        json!({"textDocument":{"uri":uri}}),
    )["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "unresolved-type")
        .cloned()
        .collect()
}

#[test]
fn missing_types_across_programs() {
    const VIEW: &str = "file:///app/src/view.cr";
    const OTHER: &str = "file:///app/src/z.cr";
    for settings in [
        json!({}),
        json!({"entrypoints":[{"path":"src/main.cr"},{"path":"src/z.cr"}]}),
    ] {
        let mut s = Server::default();
        request(
            &mut s,
            "initialize",
            json!({"microliteHost":{"platform":"darwin","arch":"arm64"},"workspaceFolders":[{"uri":ROOT,"microlite":settings}]}),
        );
        sdk(&mut s, "prelude", SDK);
        s.index_source(MAIN, Some("require \"./view\"\nclass Primary; end"), None);
        s.index_source(
            OTHER,
            Some("require \"./view\"\nclass Secondary; end"),
            None,
        );
        open(
            &mut s,
            VIEW,
            "def visit(node : Lost, a : Primary, b : Secondary) : String\nend\nclass Box(T)\n def run(x : T, y : V) forall V\n end\nend\nUnknown.new",
        );
        if settings.get("entrypoints").is_some() {
            let orphan = "file:///app/src/orphan.cr";
            open(&mut s, orphan, "def write(builder : JSON::Builder); end");
            assert!(type_warnings(&mut s, orphan).is_empty());
        }
        let issues = type_warnings(&mut s, VIEW);
        assert_eq!(issues.len(), 1, "{settings}: {issues:?}");
        assert_eq!(issues[0]["severity"], 2);
        assert_eq!(
            issues[0]["range"],
            json!({"start":{"line":0,"character":17},"end":{"line":0,"character":21}})
        );
        s.index_source(
            OTHER,
            Some("require \"./view\"\nclass Secondary; end\nclass Lost; end"),
            None,
        );
        assert!(type_warnings(&mut s, VIEW).is_empty());
        s.index_source(
            OTHER,
            Some("require \"./view\"\nrequire \"./missing\""),
            None,
        );
        assert!(type_warnings(&mut s, VIEW).is_empty());
    }
}

#[test]
fn missing_type_requires_complete_evidence() {
    let mut s = ready("def foo(a : Lost); end");
    assert!(type_warnings(&mut s, MAIN).is_empty());
    let warnings = annotation_warnings("def foo : Lost\n x : Other = 1\nend");
    assert_eq!(warnings.len(), 2, "{warnings:?}");
}

fn annotation_warnings(source: &str) -> Vec<Value> {
    let mut s = Server::default();
    request(
        &mut s,
        "initialize",
        json!({"microliteHost":{"platform":"darwin","arch":"arm64"},"workspaceFolders":[{"uri":ROOT}]}),
    );
    sdk(&mut s, "prelude", SDK);
    open(&mut s, MAIN, source);
    type_warnings(&mut s, MAIN)
}

#[test]
fn inherited_type_parameters_are_valid_annotations() {
    let source = r#"class Base(T); end
class Child < Base(String)
  def read(value : T); end
  def missing(value : Unbound); end
end
Child.new.read("")"#;
    let issues = annotation_warnings(source);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert!(issues[0]["message"].as_str().unwrap().contains("Unbound"));
}

#[test]
fn annotations_can_use_top_level_includes() {
    let source = r#"module Types
  class Item; end
end
include Types
def read(value : Item); end
class Reader
  def read(value : Item); end
end"#;
    let issues = annotation_warnings(source);
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn include_targets_see_only_previously_included_namespaces() {
    let source = r#"module Outer
  module Inner
    class Item; end
  end
end
class Consumer
  include Outer
  include Inner
  def read(value : Item); end
end"#;
    let issues = annotation_warnings(source);
    assert!(issues.is_empty(), "{issues:?}");
    let indirect = source.replace(
        "class Consumer\n  include Outer",
        "module Wrapper\n  include Outer\nend\nclass Consumer\n  include Wrapper",
    );
    assert!(annotation_warnings(&indirect).is_empty());
    let reversed = source.replace(
        "include Outer\n  include Inner",
        "include Inner\n  include Outer",
    );
    assert_eq!(annotation_warnings(&reversed).len(), 1);
    let absolute = source.replace("include Inner", "include ::Inner");
    assert_eq!(annotation_warnings(&absolute).len(), 1);
}
