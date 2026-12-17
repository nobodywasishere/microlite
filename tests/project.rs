//! Each candidate defines the same class. Its definition locations tell us
//! which require edges the editor actually follows.
use microlite::Server;
use serde_json::json;

fn selected(source: &str, flags: &[&str]) -> Vec<String> {
    selected_files(source, flags, &["on", "off", "common"])
}

fn selected_files(source: &str, flags: &[&str], files: &[&str]) -> Vec<String> {
    let mut server = Server::default();
    server.request(json!({"method":"initialize","params":{"workspaceFolders":[
        {"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr","flags":flags}]}}
    ]}}));
    for file in files {
        server.request(json!({"method":"microlite/file","params":{
            "uri":format!("file:///app/{file}.cr"), "text":"class Marker\nend\n"
        }}));
    }
    let uri = "file:///app/main.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":format!("{source}\nMarker.new\n")
        }}}),
    );
    let response = server
        .request(json!({"id":1,"method":"textDocument/definition","params":{
            "textDocument":{"uri":uri}, "position":{"line":source.split('\n').count(),"character":2}
        }}))
        .unwrap();
    response["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            item["uri"]
                .as_str()
                .unwrap()
                .trim_start_matches("file:///app/")
                .to_owned()
        })
        .collect()
}

fn conditional(condition: &str) -> String {
    format!("{{% {condition} %}}\nrequire \"./on\"\n{{% else %}}\nrequire \"./off\"\n{{% end %}}")
}

#[test]
fn configured_flags_match_literal_names_and_assignments_with_optional_negation() {
    for (condition, flags, expected) in [
        ("if flag?(:feature)", &["feature=1"][..], "on.cr"),
        ("if flag?(:feature)", &["feature_set=1"], "off.cr"),
        ("if flag?(:feature) == true", &["feature"], "on.cr"),
        ("if flag?(:feature) == true", &["feature=1"], "off.cr"),
        ("if flag?(:feature) == \"1\"", &["feature=1"], "on.cr"),
        ("if flag?(\"feature\")", &["feature"], "on.cr"),
        ("if flag?(\"my-feature\")", &["my-feature=yes"], "on.cr"),
        ("if !flag?(:feature)", &["feature"], "off.cr"),
        ("if !flag?(\"feature\")", &[], "on.cr"),
        ("unless !flag?(:feature)", &["feature=1"], "on.cr"),
        ("if flag?(:unix)", &["win32"], "off.cr"),
    ] {
        assert_eq!(
            selected(&conditional(condition), flags),
            [expected],
            "{condition} {flags:?}"
        );
    }
}

#[test]
fn active_import_arms_allow_comments_and_nonrelative_requires() {
    let source = r#"{% if flag?(:other) %}
  require "./off"
{% elsif flag?(:feature) %}
  # A local file alongside the standard library and a shard
  require "json"
  require "./on" # chosen
  require "custom_shard"
{% else %}
  require "./off"
{% end %}
require "./common""#;
    assert_eq!(selected(source, &["feature"]), ["on.cr", "common.cr"]);
}

#[test]
fn dynamic_conditions_and_executable_arms_remain_opaque() {
    for condition in [
        "if flag?(name)",
        "if flag?(\"#{name}\")",
        "if flag?(:missing) || unknown?",
        "if flag?(:feature) && flag?(name)",
        "if flag?(:missing) || flag?(\"#{name}\")",
        "if (flag?(:feature); flag?(:other))",
        "if config.flag?(:feature)",
        "if flag?(:feature, :other)",
        "if flag?(:feature) &&",
    ] {
        assert!(
            selected(&conditional(condition), &["feature"]).is_empty(),
            "{condition}"
        );
    }
    for line in [
        "puts 1",
        "require \"./off\"; puts 1",
        "require \"./#{name}\"",
        "require \"./{{name}}\"",
    ] {
        let source = format!("{{% if flag?(:feature) %}}\nrequire \"./on\"\n{line}\n{{% end %}}");
        assert!(selected(&source, &["feature"]).is_empty(), "{line}");
    }
}

#[test]
fn skipped_platform_conditions_do_not_need_their_constants() {
    for (condition, expected) in [
        ("if flag?(:feature) || unknown?", "on.cr"),
        ("if flag?(:missing) && flag?(name)", "off.cr"),
        ("if flag?(:feature) || flag?(\"#{name}\")", "on.cr"),
        (
            "if flag?(:feature) && (!flag?(:other) || Platform::LEVEL >= 2)",
            "on.cr",
        ),
    ] {
        assert_eq!(
            selected(&conditional(condition), &["feature"]),
            [expected],
            "{condition}"
        );
    }
}

#[test]
fn boolean_flags_use_crystal_precedence_and_parentheses() {
    for (condition, flags, expected) in [
        (
            "if flag?(:a) || flag?(:b) && flag?(:c)",
            &["a"][..],
            "on.cr",
        ),
        ("if (flag?(:a) || flag?(:b)) && flag?(:c)", &["a"], "off.cr"),
        ("if flag?(:a) && !flag?(:b)", &["a=enabled"], "on.cr"),
        ("if flag?(:a) && !flag?(:b)", &["a", "b"], "off.cr"),
        ("unless !(flag?(:a) || flag?(\"x-y\"))", &["x-y=1"], "on.cr"),
        ("if !!flag?(:a) || flag?(:c)", &[], "off.cr"),
        ("if flag?(:darwin) || flag?(:unix)", &["windows"], "off.cr"),
    ] {
        assert_eq!(
            selected(&conditional(condition), flags),
            [expected],
            "{condition} {flags:?}"
        );
    }
    let source = conditional(&format!("if {}flag?(:a)", "!".repeat(128)));
    assert_eq!(selected(&source, &["a"]), ["on.cr"]);
}

#[test]
fn nested_platform_requires_keep_the_selected_backend_and_shared_imports_in_order() {
    // The branch structure of Crystal 1.22.3's exception/call_stack.cr.
    let source = r#"{% if flag?(:interpreted) %}
  require "./interpreter"
{% elsif flag?(:win32) && !flag?(:gnu) %}
  require "./stackwalk"
{% elsif flag?(:wasm32) %}
  require "./null"
{% else %}
  {% if flag?(:darwin) %}
    require "./mach_o"
  {% elsif flag?(:win32) %}
    require "./pe"
  {% else %}
    require "./elf"
  {% end %}
  require "./dwarf"
  require "./libunwind"
{% end %}"#;
    let files = [
        "interpreter",
        "stackwalk",
        "null",
        "mach_o",
        "pe",
        "elf",
        "dwarf",
        "libunwind",
    ];
    for (flags, expected) in [
        (&["interpreted", "win32"][..], &["interpreter.cr"][..]),
        (&["win32"], &["stackwalk.cr"]),
        (&["wasm32"], &["null.cr"]),
        (&["darwin"], &["mach_o.cr", "dwarf.cr", "libunwind.cr"]),
        (&["win32", "gnu"], &["pe.cr", "dwarf.cr", "libunwind.cr"]),
        (&["linux"], &["elf.cr", "dwarf.cr", "libunwind.cr"]),
    ] {
        assert_eq!(selected_files(source, flags, &files), expected, "{flags:?}");
    }
}

#[test]
fn nested_unless_can_contribute_no_imports_and_resume_the_containing_arm() {
    let source = r#"{% if flag?(:feature) %}
  require "./on"
  {% unless flag?(:minimal) %}require "./common"{% end %}
  require "./off"
{% end %}"#;
    assert_eq!(
        selected(source, &["feature"]),
        ["on.cr", "common.cr", "off.cr"]
    );
    assert_eq!(
        selected(source, &["feature", "minimal"]),
        ["on.cr", "off.cr"]
    );
}

#[test]
fn selected_arms_are_atomic_across_unknown_or_executable_nested_macros() {
    for nested in [
        "{% if custom? %}require \"./off\"{% end %}",
        "{% if flag?(:feature) %}puts 1{% end %}",
        "{{ run(\"tool\") }}",
        "require \"./{% if flag?(:feature) %}off{% end %}\"",
        "# {% if flag?(:feature) %}require \"./off\"{% end %}",
        "{% if flag?(:feature) %}# hidden{% end %}require \"./off\"",
    ] {
        let source = format!(
            "{{% if flag?(:feature) %}}\nrequire \"./on\"\n{nested}\n{{% end %}}\nrequire \"./common\""
        );
        assert_eq!(selected(&source, &["feature"]), ["common.cr"], "{nested}");
    }
    let deep = format!(
        "{}require \"./off\"\n{}",
        "{% if flag?(:a) %}\n".repeat(64),
        "{% end %}\n".repeat(64)
    );
    assert_eq!(selected(&deep, &["a"]), ["off.cr"]);
}

#[test]
fn skip_file_keeps_inactive_providers_and_their_imports_out_of_dispatch() {
    let mut server = Server::default();
    server.request(json!({"method":"initialize","params":{"workspaceFolders":[{
        "uri":"file:///app","microlite":{"entrypoints":[
            {"name":"normal","path":"main.cr"},
            {"name":"docs","path":"main.cr","flags":["docs"]}
        ]}
    }]}}));
    let main = "file:///app/main.cr";
    let lib = "file:///app/library.cr";
    for (file, text) in [
        (
            "library",
            "# API\n{% skip_file unless flag?(:docs) %}\nrequire \"./hidden\"\nclass Stub; def emit; end; end",
        ),
        ("hidden", "class Extra; def emit; end; end"),
        ("model", "class Model; def emit; end; end"),
    ] {
        server.request(json!({"method":"microlite/file","params":{
            "uri":format!("file:///app/{file}.cr"), "text":text
        }}));
    }
    let source = "require \"./library\"\nrequire \"./model\"\ndef f(x); x.emit; end";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":main, "version":1, "text":source
        }}}),
    );
    let check = |s: &mut Server, unique: bool| {
        let ans = s
            .request(json!({"id":1,"method":"textDocument/definition","params":{
                "textDocument":{"uri":main},"position":{"line":2,"character":13}
            }}))
            .unwrap();
        let targets = ans["result"].as_array().unwrap();
        assert_eq!(targets.len(), usize::from(unique), "{ans}");
        if unique {
            assert_eq!(targets[0]["uri"], "file:///app/model.cr");
        }
    };
    check(&mut server, true);
    for name in ["docs", "normal"] {
        server.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app", "name":name}}));
        check(&mut server, name == "normal");
    }
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":lib, "version":1, "text":"{% skip_file %}\nclass Stub; def emit; end; end"
        }}}),
    );
    for (i, (prefix, unique)) in [
        ("{% skip_file if flag?(:docs) %}", false),
        (
            "{% unless flag?(:docs) %}\n  {% skip_file %}\n{% end %}",
            true,
        ),
        ("# {% skip_file %}", false),
        ("{% skip_file unless dynamic? %}", false),
        ("{% skip_file %}", true),
        ("{% skip_file if compare_versions(Lib::VERSION, \"1.0.0\") > 0 %}\n{% skip_file if Crystal::EventLoop.has_constant?(:Custom) %}\n{% if flag?(:docs) %}require \"./hidden\"{% else %}{% skip_file %}{% end %}", true),
        ("class Earlier; end\n{% skip_file %}", false),
    ]
    .iter()
    .enumerate()
    {
        let text = format!("{prefix}\nclass Stub; def emit; end; end");
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":lib,"version":i+2},"contentChanges":[{"text":text}]
        }}));
        check(&mut server, *unique);
    }
}

#[test]
fn imports_beside_declarations_follow_the_active_branch() {
    let source = r#"
{% if flag?(:feature) %}
  require "./on"
  @[Experimental]
  class MyFeature; end
  def foo; end
{% else %}
  private ENABLED = false
  require "./off"
{% end %}
{% unless flag?(:standalone) %}
  fun main : Int32; 0; end
  {% if flag?(:feature) %}
    require "./common"
  {% end %}
{% end %}
"#;
    assert_eq!(selected(source, &["feature"]), ["on.cr", "common.cr"]);
    assert_eq!(selected(source, &["feature", "standalone"]), ["on.cr"]);
    assert_eq!(selected(source, &[]), ["off.cr"]);
}
