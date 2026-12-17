use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///app/main.cr";
const API: &str = "file:///sdk/compiler/crystal/macros.cr";
const SOURCE: &str = r#"def report(value); end
{% if flag?(:preview) %}
  report(1)
  {% if flag?(:nested) %}
    report(2)
  {% end %}
{% elsif compare_versions(Crystal::VERSION, "1.20.0") >= 0 %}
  report(3)
{% else %}
  report(4)
{% end %}
{% unless flag?(:preview) %}
  report(5)
{% end %}"#;

fn rpc(server: &mut Server, method: &str, params: Value) -> Value {
    let response = server
        .request(json!({"id":1, "method":method, "params":params}))
        .unwrap();
    assert!(response["error"].is_null(), "{response}");
    response["result"].clone()
}

fn setup() -> Server {
    let mut server = Server::default();
    rpc(
        &mut server,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[
            {"name":"stable", "path":"main.cr","crystalVersion":"1.22.3"},
            {"name":"next", "path":"main.cr","crystalVersion":"1.23.0-dev", "flags":["preview", "nested"]}
        ]}}]}),
    );
    rpc(
        &mut server,
        "microlite/stdlib",
        json!({"rootUri":"file:///sdk","uri":API,"text":r#"module Crystal::Macros
  # Tests a flag.
  def flag?(name) : BoolLiteral; end
  # Compares versions.
  def compare_versions(v1 : StringLiteral, v2 : StringLiteral) : NumberLiteral; end
end"#}),
    );
    rpc(
        &mut server,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":URI,"text":SOURCE,"version":1}}),
    );
    server
}

fn at(s: &mut Server, method: &str, line: usize, needle: &str) -> Value {
    let (left, right) = needle.split_once('¦').unwrap();
    let text = SOURCE.lines().nth(line).unwrap();
    let col = text.find(&format!("{left}{right}")).unwrap() + left.len();
    rpc(
        s,
        &format!("textDocument/{method}"),
        json!({"textDocument":{"uri":URI},"position":{"line":line, "character":text[..col].encode_utf16().count()}}),
    )
}

#[test]
fn selected_flag_version_and_unless_directives_keep_sdk_queries() {
    let mut s = setup();
    for (line, name, argument, index, sdk_line) in [
        (1, "fl¦ag?", "flag?(¦", 0, 2),
        (6, "compare_ve¦rsions", ", ¦\"", 1, 4),
        (11, "fl¦ag?", "flag?(¦", 0, 2),
    ] {
        let target = at(&mut s, "definition", line, name);
        assert_eq!(target[0]["uri"], API, "{line}: {target}");
        assert_eq!(target[0]["range"]["start"]["line"], sdk_line);
        let label = name.replace('¦', "");
        let hover = at(&mut s, "hover", line, name);
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains(&format!("def {label}("))
        );
        let help = at(&mut s, "signatureHelp", line, argument);
        assert_eq!(help["activeParameter"], index, "{line}: {help}");
        let items = at(&mut s, "completion", line, name);
        let item = items
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["label"] == label)
            .unwrap();
        assert_eq!(item["textEdit"]["newText"], label);
        assert!(item["documentation"]["value"].is_string());
    }
}

#[test]
fn only_active_bodies_and_their_nested_guards_follow_entrypoint_changes() {
    let mut s = setup();
    for (name, active, hidden) in [
        ("stable", &[7, 12][..], &[2, 4, 9][..]),
        ("next", &[2, 4], &[7, 9, 12]),
        ("stable", &[7, 12], &[2, 4, 9]),
    ] {
        rpc(
            &mut s,
            "microlite/selectEntrypoint",
            json!({"rootUri":"file:///app", "name":name}),
        );
        for &line in active {
            let target = at(&mut s, "definition", line, "rep¦ort");
            assert_eq!(target[0]["uri"], URI, "{name}:{line}: {target}");
        }
        for &line in hidden {
            assert_eq!(at(&mut s, "definition", line, "rep¦ort"), json!([]));
            assert_eq!(at(&mut s, "completion", line, "rep¦ort"), json!([]));
            assert!(at(&mut s, "signatureHelp", line, "report(¦").is_null());
        }
        let nested = at(&mut s, "definition", 3, "fl¦ag?");
        if name == "next" {
            assert_eq!(nested[0]["uri"], API);
        } else {
            assert_eq!(nested, json!([]));
        }
        // An unless with no selected arm still has a real header.
        assert_eq!(at(&mut s, "definition", 11, "fl¦ag?")[0]["uri"], API);
    }
}

#[test]
fn nonliteral_arms_keep_complete_splices_in_the_selected_branch_only() {
    let mut s = setup();
    let text = r#"{% if flag?(:preview) %}
  def next_{{ flag?(:alpha) }}; end
{% elsif flag?(:never) %}
  def unused_{{ flag?(:beta) }}; end
{% else %}
  def normal_{{ flag?(:gamma) }}; end
{% end %}"#;
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":URI,"version":2},"contentChanges":[{"text":text}]}),
    );
    for (name, active) in [("stable", 5), ("next", 1)] {
        rpc(
            &mut s,
            "microlite/selectEntrypoint",
            json!({"rootUri":"file:///app", "name":name}),
        );
        for line in [1, 3, 5] {
            let column = text.lines().nth(line).unwrap().find("flag?").unwrap() + 1;
            let targets = rpc(
                &mut s,
                "textDocument/definition",
                json!({"textDocument":{"uri":URI},"position":{"line":line,"character":column}}),
            );
            if line == active {
                assert_eq!(targets[0]["uri"], API, "{name} {line}: {targets}");
            } else {
                assert_eq!(targets, json!([]), "{name} {line}");
            }
        }
    }
}
