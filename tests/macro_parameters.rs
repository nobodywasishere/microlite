use microlite::Server;
use serde_json::{Value, json};

const API: &str = r#"{% skip_file unless flag?(:docs) %}
module Crystal::Macros
  # Compares two versions.
  def compare_versions(v1 : StringLiteral, v2 : StringLiteral) : NumberLiteral; end
  def flag?(name) : BoolLiteral; end
  def env(name) : StringLiteral | NilLiteral; end
  def run(filename, *args) : MacroId; end
  abstract class ASTNode
    def warning(message : StringLiteral) : NilLiteral; end
    def stringify : StringLiteral; end
  end
  class StringLiteral < ASTNode
    def split(text : StringLiteral) : ArrayLiteral(StringLiteral); end
    def split(regex : RegexLiteral) : ArrayLiteral(StringLiteral); end
    def split(node : ASTNode) : ArrayLiteral(StringLiteral); end
    def gsub(regex : RegexLiteral, &) : StringLiteral; end
    def gsub(regex : RegexLiteral, replacement : StringLiteral) : StringLiteral; end
  end
  class RegexLiteral < ASTNode; end
  class NumberLiteral < ASTNode; end
  class TypeNode < ASTNode
    def name(*, generic_args : BoolLiteral = true) : MacroId; end
    def constant(name : StringLiteral | SymbolLiteral | MacroId) : ASTNode; end
  end
end"#;

const RUNTIME: &str = r#"def compare_versions(runtime_a, runtime_b); end
def runtime_only(key); end
class String
  def split(delimiter : String); end
  def replace(old, new); end
end
macro expose(data); end
"#;

fn query(source: &str, method: &str) -> Value {
    let mut server = Server::default();
    let uri = "file:///app/main.cr";
    let position = |s: &str| {
        json!({
            "line":s.matches('\n').count(),
            "character":s.rsplit('\n').next().unwrap().encode_utf16().count()
        })
    };
    let send = |server: &mut Server, method: &str, params: Value| {
        let reply = server
            .request(json!({"id":1,"method": method,"params":params}))
            .unwrap();
        assert!(reply.get("error").is_none(), "{source}: {reply}");
        reply["result"].clone()
    };
    send(
        &mut server,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app"}]}),
    );
    send(
        &mut server,
        "microlite/stdlib",
        json!({"rootUri":"file:///sdk", "uri":"file:///sdk/compiler/crystal/macros.cr","text":API}),
    );
    let text = format!("{RUNTIME}{}", source.replace('¦', ""));
    send(
        &mut server,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"text":text,"version":1}}),
    );
    let mut params = json!({"textDocument":{"uri":uri}});
    if let Some((before, _)) = source.split_once('¦') {
        params["position"] = position(&format!("{RUNTIME}{before}"));
    } else {
        params["range"] = json!({"start":position(RUNTIME),"end":position(&text)});
    }
    send(&mut server, &format!("textDocument/{method}"), params)
}

fn signature(expr: &str) -> Value {
    query(expr, "signatureHelp")
}

fn labels(expr: &str) -> Vec<String> {
    query(expr, "inlayHint")
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 2)
        .map(|h| h["label"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn global_calls_recover_signatures_and_nested_active_arguments() {
    for (source, index) in [
        ("{{ compare_versions(¦) }}", 0),
        ("{{ compare_versions(¦", 0),
        (r#"{{ compare_versions("1.0", ¦"2.0") }}"#, 1),
        (r#"{{ compare_versions "1.0", ¦"2.0" }}"#, 1),
        (
            r#"{% if compare_versions("1.0", ¦"2.0") > 0 %} ok {% end %}"#,
            1,
        ),
        (
            r#"macro test(a)
  {{ compare_versions(a.stringify, ¦
end"#,
            1,
        ),
    ] {
        let help = signature(source);
        assert_eq!(help["activeParameter"], index, "{source}: {help}");
        assert_eq!(help["signatures"].as_array().unwrap().len(), 1);
        let first = &help["signatures"][0];
        assert_eq!(
            first["label"],
            "def compare_versions(v1 : StringLiteral, v2 : StringLiteral) : NumberLiteral"
        );
        assert_eq!(first["documentation"]["value"], "Compares two versions.");
    }
    assert_eq!(
        signature(r#"{{ compare_versions(env(¦"A"), "v") }}"#)["signatures"][0]["label"],
        "def env(name) : StringLiteral | NilLiteral"
    );
}

#[test]
fn explicit_and_inherited_macro_receivers_include_unfinished_calls() {
    for expr in [
        "{{ @type.constant(¦) }}",
        "{{ @type.constant(¦",
        "{% @type.constant(¦ %}",
    ] {
        let help = signature(expr);
        assert_eq!(
            help["signatures"][0]["label"],
            "def constant(name : StringLiteral | SymbolLiteral | MacroId) : ASTNode",
            "{expr}: {help}"
        );
    }
    let source = "macro test(a)\n  {{ a.warning(¦\"hello\") }}\nend";
    assert_eq!(
        signature(source)["signatures"][0]["label"],
        "def warning(message : StringLiteral) : NilLiteral"
    );
    let incomplete = signature("macro test(a)\n  {{ a.stringify.split(¦\nend");
    assert_eq!(
        incomplete["signatures"].as_array().map(Vec::len),
        Some(3),
        "{incomplete}"
    );
    let named = signature("{{ @type.name(generic_args: ¦false) }}");
    assert_eq!(named["activeParameter"], 0, "{named}");
    assert_eq!(
        named["signatures"][0]["parameters"][0]["label"],
        "generic_args : BoolLiteral = true"
    );
}

#[test]
fn overloads_use_syntax_node_types_and_keyword_and_block_shape() {
    for (argument, index, label) in [
        (r#"",""#, 0, "text:"),
        ("/,/", 1, "regex:"),
        ("1", 2, "node:"),
    ] {
        let code = format!("macro test(a)\n {{{{ a.stringify.split(¦{argument}) }}}}\nend");
        let help = signature(&code);
        assert_eq!(help["activeSignature"], index, "{code}: {help}");
        assert_eq!(labels(&code.replace('¦', "")), [label]);
    }
    assert_eq!(
        labels(r#"{{ "x".gsub(/x/, "y") }}"#),
        ["regex:", "replacement:"]
    );
    assert_eq!(labels(r#"{{ "x".gsub(/x/) { |m| m } }}"#), ["regex:"]);
    assert_eq!(
        labels(
            r#"macro test
  {% if flag?(:feature) %} {{ run("bin", 1, 2) }} {% end %}
end"#
        ),
        ["name:", "filename:"]
    );
    assert_eq!(
        labels(r#"{{ compare_versions(env("A"), "B") }}"#),
        ["v1:", "name:", "v2:"]
    );
    assert!(labels("{{ @type.name(generic_args: false) }}").is_empty());
}

#[test]
fn runtime_and_compile_time_names_are_kept_separate() {
    for code in [
        "{{ runtime_only(¦1) }}",
        r#"{{ "abc".replace(¦"a","b") }}"#,
        r#"{{ "abc".replace(¦"#,
        "flag?(¦1)",
    ] {
        assert!(signature(code).is_null(), "{code}");
        assert!(labels(&code.replace('¦', "")).is_empty(), "{code}");
    }
    assert_eq!(
        labels(r#"compare_versions("x", "y")"#),
        ["runtime_a:", "runtime_b:"]
    );
    assert_eq!(labels(r#""x".split(",")"#), ["delimiter:"]);
    assert_eq!(labels("expose(1)"), ["data:"]);
    assert_eq!(labels("{{ expose(1) }}"), ["data:"]);
}

#[test]
fn nested_labels_respect_utf16_offsets_and_do_not_repeat_matching_names() {
    let source = r#"macro show(v1)
  {{ compare_versions(v1, "🧊".split(/,/)) }}
end"#;
    let hints = query(source, "inlayHint");
    let hints = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 2)
        .collect::<Vec<_>>();
    assert_eq!(hints.len(), 2, "{hints:?}");
    let line = source.lines().nth(1).unwrap();
    for (hint, label, arg) in [(hints[0], "v2:", r#""🧊""#), (hints[1], "regex:", "/,/")] {
        let start = line.find(arg).unwrap();
        assert_eq!(hint["label"], label);
        assert_eq!(
            hint["position"],
            json!({"line":RUNTIME.lines().count()+1,"character":line[..start].encode_utf16().count()})
        );
    }
}
