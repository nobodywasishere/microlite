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
