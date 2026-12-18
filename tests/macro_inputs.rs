use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let r = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(r.get("error").is_none(), "{method}: {r}");
    r["result"].clone()
}

fn open(s: &mut Server, uri: &str, text: &str) {
    rpc(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"version":1,"text":text}}),
    );
}

fn change(s: &mut Server, uri: &str, v: i32, text: &str) {
    rpc(
        s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":v},"contentChanges":[{"text":text}]}),
    );
}

fn workspace(text: &str) -> Server {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[
        {"path":"main.cr","name":"a","flags":["custom"]},
        {"path":"main.cr","name":"b","crystalVersion":"1.20.0"}
    ]}},{"uri":"file:///app/nested"}]}),
    );
    open(&mut s, MAIN, text);
    s
}

fn query(s: &mut Server, method: &str, line: usize, character: usize) -> Value {
    rpc(
        s,
        &format!("textDocument/{method}"),
        json!({"textDocument":{"uri":MAIN},"position":{"line":line,"character":character}}),
    )
}

fn requests(s: &mut Server) -> Vec<Value> {
    rpc(s, "microlite/macroRequests", json!({}))
        .as_array()
        .unwrap()
        .clone()
}

fn reply(s: &mut Server, ticket: &Value, state: &str, text: Option<&str>) -> bool {
    rpc(
        s,
        "microlite/macroInput",
        json!({"ticket":ticket,"state":state,"text":text}),
    ) == true
}

fn defined(s: &mut Server, line: usize) -> bool {
    query(s, "definition", line, 6)
        .as_array()
        .is_some_and(|a| !a.is_empty())
}

const INSTALL: &str = r#"macro install(file)
  {% if read_file?(file) %}
    def self.{{read_file(file).strip.id}} : Int32; 42; end
  {% else %}
    def self.fallback; end
  {% end %}
end
class Box
  install "data/a + #.txt"
end
Box.count
Box.size
Box.fallback
Box."#;

#[test]
fn deferred_queries_and_rejected_renames_never_request_macro_inputs() {
    let mut s = workspace(INSTALL);
    s.begin_indexing();
    for method in ["hover", "prepareRename", "rename"] {
        let response = s
            .request(json!({"id":1,"method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":MAIN},"position":{"line":10,"character":6},
            "newName":"total"}}))
            .unwrap();
        assert_eq!(response["error"]["code"], -32803);
    }
    assert!(requests(&mut s).is_empty());
    s.finish_indexing(true);
    assert!(!defined(&mut s, 10));
    assert_eq!(requests(&mut s).len(), 1);
}

#[test]
fn missing_creation_unsaved_edit_and_deletion_retract_obsolete_members() {
    let mut s = workspace(INSTALL);
    assert!(!defined(&mut s, 10));
    assert!(!defined(&mut s, 12));
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1);
    let ticket = &jobs[0]["ticket"];
    assert_eq!(jobs[0]["kind"], "read");
    assert_eq!(jobs[0]["uri"], "file:///app/data/a%20%2B%20%23.txt");
    for state in ["pending", "error", "unavailable"] {
        reply(&mut s, ticket, state, None);
        assert!(!defined(&mut s, 12));
    }
    assert!(reply(&mut s, ticket, "missing", None));
    assert!(defined(&mut s, 12));
    for (value, yes, no) in [("count\n", 10, 11), ("  size", 11, 10), ("count", 10, 11)] {
        assert!(reply(&mut s, ticket, "file", Some(value)));
        assert!(defined(&mut s, yes));
        assert!(!defined(&mut s, no));
        assert!(!defined(&mut s, 12));
        let names = query(&mut s, "completion", 13, 4);
        assert!(
            names
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["label"] == value.trim()),
            "{names}"
        );
        assert!(query(&mut s, "hover", yes, 6).to_string().contains("Int32"));
        assert!(!reply(&mut s, ticket, "file", Some(value)));
        assert!(requests(&mut s).is_empty());
    }
    reply(&mut s, ticket, "missing", None);
    assert!(!defined(&mut s, 10));
    assert!(defined(&mut s, 12));
}

#[test]
fn file_exists_and_optional_read_share_a_watch_but_preserve_their_semantics() {
    let mut s = workspace(
        r#"class Box
  {% if file_exists?("file") %}
    def self.exists; end
  {% end %}
  {% if read_file?("./file") %}
    def self.readable; end
  {% else %}
    def self.absent; end
  {% end %}
  {% begin %}def self.{{read_file("file").id}}; end{% end %}
end
Box.exists
Box.readable
Box.absent
Box.method"#,
    );
    assert!(!defined(&mut s, 11));
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1);
    for (state, text, expected) in [
        ("file", Some(""), [true, true, false, false]),
        ("file", Some("method"), [true, true, false, true]),
        ("directory", None, [true, false, true, false]),
        ("missing", None, [false, false, true, false]),
        ("file", None, [true, false, false, false]),
        ("pending", None, [false; 4]),
    ] {
        reply(&mut s, &jobs[0]["ticket"], state, text);
        assert_eq!(
            [11, 12, 13, 14].map(|i| defined(&mut s, i)),
            expected,
            "{state} {text:?}"
        );
    }
}

#[test]
fn raw_source_edits_invalidate_reads_even_with_identical_declarations() {
    let mut s = workspace(
        "class Box\n  {% begin %}def self.{{read_file(\"data.cr\").strip.id}}; end{% end %}\nend\nBox.first\nBox.second",
    );
    let data = "file:///app/data.cr";
    rpc(&mut s, "microlite/file", json!({"uri":data,"text":"first"}));
    assert!(defined(&mut s, 3));
    open(&mut s, data, "first");
    change(&mut s, data, 2, "second");
    assert!(!defined(&mut s, 3));
    assert!(defined(&mut s, 4));
    rpc(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":data}}),
    );
    assert!(defined(&mut s, 3));
    assert!(!defined(&mut s, 4));
    assert!(requests(&mut s).is_empty());
}

#[test]
fn only_demanded_in_project_paths_are_requested_and_old_target_tickets_die() {
    let mut s = workspace(
        r#"{{read_file("../outside")}}
{{read_file("nested/secret")}}
{{read_file("/app2/secret")}}
{% if false %}{{read_file("never")}}{% end %}
{{read_file("sub/../name.txt").id}}
Box.count"#,
    );
    assert!(!defined(&mut s, 5));
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0]["uri"], "file:///app/name.txt");
    rpc(
        &mut s,
        "microlite/selectEntrypoint",
        json!({"rootUri":"file:///app","name":"b"}),
    );
    let text = Some("class Box; def self.count; end; end");
    assert!(!reply(&mut s, &jobs[0]["ticket"], "file", text));
    assert!(!defined(&mut s, 5));
    let next = requests(&mut s);
    assert_eq!(next[0]["kind"], "drop");
    assert_ne!(next[1]["ticket"], jobs[0]["ticket"]);
    assert!(reply(&mut s, &next[1]["ticket"], "file", text));
    assert!(defined(&mut s, 5));
}

#[test]
fn uncalled_body_reads_recompute_without_injecting_literal_contents_as_code() {
    let mut s = workspace(
        r#"def unused
  data = {{ read_file("schema.json") }}
  data
end"#,
    );
    query(&mut s, "hover", 2, 3);
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1);
    reply(
        &mut s,
        &jobs[0]["ticket"],
        "file",
        Some("true\n\"#{boom}\""),
    );
    let hover = query(&mut s, "hover", 2, 3);
    assert!(hover.to_string().contains("String"), "{hover}");
}

#[test]
fn definition_and_call_directories_are_distinct_and_unused_paths_are_released() {
    let src = "require \"./lib/macros\"\nclass Box\n  install\nend\nBox.size";
    let mut s = workspace(src);
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":"file:///app/lib/macros.cr","text":r##"macro install(dir = __DIR__)
  {% if file_exists?("#{__DIR__}/enabled") %}
    def self.{{ read_file("#{dir.id}/key").strip.id }}; end
  {% end %}
end"##}),
    );
    assert!(!defined(&mut s, 4));
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["uri"], "file:///app/lib/enabled");
    reply(&mut s, &jobs[0]["ticket"], "file", Some(""));
    assert!(!defined(&mut s, 4));
    let next = requests(&mut s);
    assert_eq!(next[0]["uri"], "file:///app/key");
    reply(&mut s, &next[0]["ticket"], "file", Some("size"));
    assert!(defined(&mut s, 4));
    change(&mut s, MAIN, 2, &src.replace("  install", ""));
    assert!(!defined(&mut s, 4));
    let released = requests(&mut s);
    assert_eq!(released.len(), 2);
    assert!(released.iter().all(|r| r["kind"] == "drop"));
}

#[test]
fn guards_on_real_inputs_do_not_fall_through_on_host_failures() {
    let mut s = workspace(
        "class Box\n  {% if read_file(\"needed\") %}\n    def self.success; end\n  {% else %}\n    def self.bad; end\n  {% end %}\nend\nBox.success\nBox.bad",
    );
    assert!(!defined(&mut s, 7));
    let job = requests(&mut s).remove(0);
    for state in ["missing", "unavailable", "directory", "error"] {
        reply(&mut s, &job["ticket"], state, None);
        assert!(!defined(&mut s, 7));
        assert!(!defined(&mut s, 8));
    }
    reply(&mut s, &job["ticket"], "file", Some(""));
    assert!(defined(&mut s, 7));
}

const GENERATOR: &str = "file:///app/lib/tool.cr";

fn generator_fixture() -> Server {
    let mut s = workspace(
        "require \"./lib/emit\"\nclass Box\n  emit \"size\"\n  emit \"count\"\nend\nBox.size\nBox.count\nBox.bad",
    );
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":GENERATOR,"text":"puts ARGV.first"}),
    );
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":"file:///app/lib/emit.cr","text":r#"macro emit(key)
  def self.{{run("./tool", key, "a b", :tag, 42, "").chomp}} : Int32; 1; end
end"#}),
    );
    s
}

#[test]
fn generator_results_are_exact_per_invocation_and_only_live_tickets_can_change_the_index() {
    let mut s = generator_fixture();
    assert!(!defined(&mut s, 5));
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    for (job, name) in jobs.iter().zip(["size", "count"]) {
        assert_eq!(job["kind"], "run");
        assert_eq!(job["uri"], GENERATOR);
        assert_eq!(job["argv"], json!([name, "a b", "tag", "42", ""]));
        assert_eq!(job["flags"], json!(["custom"]));
        assert_eq!(job["rootUri"], "file:///app/");
    }
    assert!(!requests(&mut s).iter().any(|j| j["kind"] == "run"));
    reply(&mut s, &jobs[0]["ticket"], "file", Some("size\r\n"));
    assert!(defined(&mut s, 5));
    assert!(!defined(&mut s, 6));
    reply(&mut s, &jobs[1]["ticket"], "error", Some("bad"));
    assert!(!defined(&mut s, 7));
    assert!(requests(&mut s).is_empty());
    rpc(
        &mut s,
        "microlite/invalidateRuns",
        json!({"rootUri":"file:///unrelated"}),
    );
    assert!(defined(&mut s, 5));
    rpc(
        &mut s,
        "microlite/invalidateRuns",
        json!({"rootUri":"file:///app"}),
    );
    assert!(!reply(&mut s, &jobs[0]["ticket"], "file", Some("bad")));
    assert!(!defined(&mut s, 5));
    let next = requests(&mut s);
    assert_eq!(next.len(), 2);
    assert!(!reply(
        &mut s,
        &next[0]["ticket"],
        "file",
        Some(&"x".repeat(65537))
    ));
    rpc(
        &mut s,
        "microlite/selectEntrypoint",
        json!({"rootUri":"file:///app","name":"b"}),
    );
    assert!(!reply(&mut s, &next[1]["ticket"], "file", Some("bad")));
    assert!(!defined(&mut s, 7));
    assert!(
        requests(&mut s)
            .iter()
            .all(|j| j["crystalVersion"] == "1.20.0")
    );
}

#[test]
fn run_in_uncalled_macro_expression_is_a_raw_macro_id_and_deduplicated() {
    let mut s = workspace(
        r#"require "./lib/emit"
def never
  value = emit("key")
  value
end
class Box
  {{ run("./lib/tool", "key") }}
end
Box.size"#,
    );
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":GENERATOR,"text":"puts 1"}),
    );
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":"file:///app/lib/emit.cr","text":r#"macro emit(key)
  {{run("./tool",key).chomp.stringify}}
end"#}),
    );
    query(&mut s, "hover", 3, 3);
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    reply(
        &mut s,
        &jobs[0]["ticket"],
        "file",
        Some("def self.size; end\n"),
    );
    assert!(defined(&mut s, 8));
    let hover = query(&mut s, "hover", 3, 3);
    assert!(hover.to_string().contains("String"), "{hover}");
    assert!(requests(&mut s).is_empty());
}

#[test]
fn generators_are_never_scheduled_for_dirty_or_unknown_source_or_speculative_guards() {
    let mut s = generator_fixture();
    open(&mut s, GENERATOR, "unpublished");
    assert!(!defined(&mut s, 5));
    assert!(requests(&mut s).is_empty());
    change(
        &mut s,
        MAIN,
        2,
        r#"{% if env("X") %}
  {{run("./lib/tool")}}
{% end %}
{{run("./absent")}}
{{run("../outside")}}
{{run("./lib/*")}}
Box.bad"#,
    );
    rpc(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":GENERATOR}}),
    );
    assert!(!defined(&mut s, 6));
    assert!(requests(&mut s).is_empty());
}

#[test]
fn only_the_resolved_sdk_processor_can_generate_live_ecr_without_the_host() {
    let mut s = workspace(
        "class Box\n  {{run(\"ecr/process\", \"view.ecr\", \"io\")}}\nend\nBox.count\nBox.size",
    );
    rpc(
        &mut s,
        "microlite/stdlib",
        json!({"uri":"file:///sdk/ecr/process.cr","text":"# sdk","rootUri":"file:///sdk/"}),
    );
    let uri = "file:///app/view.ecr";
    open(&mut s, uri, "<% def self.count; end %>");
    assert!(defined(&mut s, 3));
    assert!(!defined(&mut s, 4));
    change(&mut s, uri, 2, "<% def self.size; end %>");
    assert!(!defined(&mut s, 3));
    assert!(defined(&mut s, 4));
    assert!(requests(&mut s).is_empty());
    let shadow = "file:///app/lib/ecr/process.cr";
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":shadow,"text":"# local generator"}),
    );
    assert!(!defined(&mut s, 4));
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["uri"], shadow);
}

#[test]
fn dirty_generator_and_replacement_reject_old_results_even_without_host_events() {
    let mut s = generator_fixture();
    assert!(!defined(&mut s, 5));
    let jobs = requests(&mut s);
    reply(&mut s, &jobs[0]["ticket"], "file", Some("size"));
    assert!(defined(&mut s, 5));
    open(&mut s, GENERATOR, "puts ARGV.first");
    change(&mut s, GENERATOR, 2, "puts 123");
    assert!(!defined(&mut s, 5));
    assert!(!reply(&mut s, &jobs[1]["ticket"], "file", Some("bad")));
    assert!(requests(&mut s).is_empty());
    rpc(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":GENERATOR}}),
    );
    assert!(!defined(&mut s, 5));
    let next = requests(&mut s);
    assert_eq!(next.len(), 2);
    rpc(
        &mut s,
        "microlite/file",
        json!({"uri":GENERATOR,"text":"puts :new"}),
    );
    assert!(!reply(&mut s, &next[0]["ticket"], "file", Some("bad")));
    assert!(!defined(&mut s, 7));
}

#[test]
fn data_larger_than_the_generated_source_budget_is_still_a_string() {
    let mut s = workspace("def preview\n  data = {{ read_file(\"large.json\") }}\n  data\nend");
    query(&mut s, "hover", 2, 3);
    let job = requests(&mut s).remove(0);
    reply(&mut s, &job["ticket"], "file", Some(&" ".repeat(2_300_000)));
    let hover = query(&mut s, "hover", 2, 3);
    assert!(hover.to_string().contains("String"), "{hover}");
    reply(&mut s, &job["ticket"], "missing", None);
    assert!(!query(&mut s, "hover", 2, 3).to_string().contains("String"));
}

#[test]
fn literal_requires_follow_active_file_guards_and_drop_old_edges() {
    let mut s = workspace(
        r#"{% if file_exists?("use_a") %}
  require "./a"
{% else %}
  require "./b"
{% end %}
Box.first
Box.second"#,
    );
    for (key, name) in [("a", "first"), ("b", "second")] {
        rpc(
            &mut s,
            "microlite/file",
            json!({"uri":format!("file:///app/{key}.cr"),"text":format!("class Box; def self.{name}; end; end")}),
        );
    }
    assert!(!defined(&mut s, 5));
    assert!(!defined(&mut s, 6));
    let job = requests(&mut s).remove(0);
    for (state, a, b) in [
        ("missing", false, true),
        ("file", true, false),
        ("unavailable", false, false),
    ] {
        reply(&mut s, &job["ticket"], state, Some(""));
        assert_eq!((defined(&mut s, 5), defined(&mut s, 6)), (a, b), "{state}");
    }
    reply(&mut s, &job["ticket"], "file", Some(""));
    assert!(defined(&mut s, 5));
    change(
        &mut s,
        MAIN,
        2,
        r#"{% if file_exists?("new_setting") %}
  require "./a"
{% else %}
  require "./b"
{% end %}
Box.first
Box.second"#,
    );
    assert!(!defined(&mut s, 5));
    let next = requests(&mut s);
    assert!(
        next.iter()
            .any(|r| r["kind"] == "drop" && r["ticket"] == job["ticket"])
    );
    let read = next.iter().find(|r| r["kind"] == "read").unwrap();
    assert_eq!(read["uri"], "file:///app/new_setting");
    reply(&mut s, &read["ticket"], "missing", None);
    assert!(defined(&mut s, 6));
}

#[test]
fn a_replayed_caller_keeps_the_watch_owned_by_a_macro_constant() {
    let lib = "file:///app/lib.cr";
    let source = r#"NAME = {{ read_file("name.txt").strip }}
{% if true %}def marker; 1; end{% end %}"#;
    let mut s = workspace(
        r#"require "./lib"
class Box
  {% begin %}def self.{{NAME.id}}; end{% end %}
end
Box.first
Box.second"#,
    );
    open(&mut s, lib, source);
    assert!(!defined(&mut s, 4));
    let jobs = requests(&mut s);
    assert_eq!(jobs.len(), 1);
    let ticket = &jobs[0]["ticket"];
    assert!(reply(&mut s, ticket, "file", Some("first")));
    assert!(defined(&mut s, 4));

    // The macro block regenerates the same declarations. The separate
    // caller still needs NAME to be evaluated in the context of lib.cr.
    change(&mut s, lib, 2, &source.replace("marker; 1", "marker; 2"));
    assert!(defined(&mut s, 4));
    assert!(requests(&mut s).is_empty());
    assert!(reply(&mut s, ticket, "file", Some("second")));
    assert!(!defined(&mut s, 4));
    assert!(defined(&mut s, 5));

    change(&mut s, lib, 3, "NAME = \"first\"");
    assert!(defined(&mut s, 4));
    assert!(!defined(&mut s, 5));
    let drops = requests(&mut s);
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0]["kind"], "drop");
    assert!(!reply(&mut s, ticket, "file", Some("second")));
}
