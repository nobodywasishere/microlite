use microlite::Server;
use serde_json::{Value, json};

const CLIENT: &str = "file:///app/main.cr";
const LIBRARY: &str = "file:///app/tools.cr";
const LIB: &str = r#"module Tools
  class Row
    def title : String; "hello"; end
  end
  class Reader
    def fetch(key : Int32) : Row; Row.new; end
    def fetch(key : String) : Bool; false; end
    def selected : Row; Row.new; end
  end

  macro make_row
    {{ @type }}::Row.new
  end
  macro defaulted(value = Tools::Row.new)
    {{ value }}
  end
  macro field(object, name)
    {{ object }}.{{ name.id }}
  end
  macro lookup(receiver, key)
    copy = {{ receiver }}
    copy.fetch({{ key }})
  end
  macro chained(value)
    Tools.field({{ value }}, :selected)
  end
  macro around(&block)
    answer = {{ block.body }}
    answer.selected
  end
end"#;

fn open(server: &mut Server, uri: &str, text: &str) {
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":text
        }}}),
    );
}

fn query(server: &mut Server, method: &str, marked: &str) -> Value {
    let (prefix, _) = marked.split_once('¦').unwrap();
    let reply = server.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":CLIENT},
        "position":{"line":prefix.matches('\n').count(),"character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()},
        "range":{"start":{"line":0,"character":0},"end":{"line":marked.lines().count(),"character":0}}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn run(method: &str, source: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"initialize","params":{"workspaceFolders":[
        {"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr","flags":["active"]}]}}
    ]}}));
    server.request(json!({"method":"microlite/file","params":{"uri":LIBRARY,"text":LIB}}));
    let marked = format!("require \"./tools\"\n{source}\n");
    open(&mut server, CLIENT, &marked.replace('¦', ""));
    query(&mut server, method, &marked)
}

#[test]
fn generated_expressions_dispatch_in_uncalled_methods_and_narrow_the_callers_locals() {
    for expression in [
        "Tools.field(input, :selected)",
        "Tools.field(input, \"selected\")",
        "Tools.chained(input)",
        "Tools.defaulted()",
        "Tools.lookup(input, key)",
        "Tools.lookup(receiver: input, key: 3)",
        "Tools.around { input }",
    ] {
        let code = format!(
            "def preview(input : Tools::Reader?, key : Int32)\n  return unless input\n  found = {expression}\n  found.ti¦tle\nend"
        );
        let target = run("definition", &code);
        assert_eq!(target[0]["uri"], LIBRARY, "{code}: {target}");
        assert_eq!(target[0]["range"]["start"]["line"], 2, "{code}");
        assert_eq!(
            run("hover", &code)["contents"]["value"],
            "def title : String",
            "{code}"
        );
    }
    let source = "reader = Tools::Reader.new\nTools.lookup(reader, 1).¦";
    let items = run("completion", source);
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "title"),
        "{items}"
    );
    let code = "r = Tools::Reader.new\nanswer = Tools.lookup(r, \"key\")\nan¦swer";
    assert_eq!(run("hover", code)["contents"]["value"], "answer : Bool");
}

#[test]
fn inferred_local_and_return_hints_keep_known_and_unknown_expansion_branches() {
    let source = r#"def preview(input : Tools::Reader, flag : Bool)
  row¦ = Tools.lookup(input, 3)
  missing = Tools.field(input, unknown_name)
  flag ? row : missing
end"#;
    let hints = run("inlayHint", source);
    let labels: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == 1)
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, [": ~Tools::Row", ": Tools::Row", ": _"]);
}

#[test]
fn expansion_respects_runtime_owner_and_shadowing() {
    let source = r#"class Host
  def source : Tools::Reader; Tools::Reader.new; end
  def preview
    Tools.field(source, :selected).ti¦tle
  end
end"#;
    assert_eq!(run("definition", source)[0]["uri"], LIBRARY);
    let qualified = source.replace("Tools.field(source, :selected)", "Tools.make_row");
    assert_eq!(run("definition", &qualified)[0]["uri"], LIBRARY);
    let shadowed = source.replace("def preview", "def preview(source)");
    assert_eq!(run("definition", &shadowed), json!([]));
    let scope = r#"macro choose(name)
  {{ name.id }}.new
end
module Local
  class Row
    def active? : Bool; true; end
  end
  def self.example
    choose(:Row).ac¦tive?
  end
end"#;
    assert_eq!(
        run("hover", scope)["contents"]["value"],
        "def active? : Bool"
    );
}

#[test]
fn inline_macro_results_use_the_same_context_and_flags_as_named_macros() {
    let source = r#"def demo(item : Tools::Row)
  result = {% if flag?(:active) %} item {% else %} false {% end %}
  result.ti¦tle
end"#;
    assert_eq!(run("definition", source)[0]["uri"], LIBRARY);
    assert_eq!(
        run("definition", &source.replace(":active", ":missing")),
        json!([])
    );
    let inline = "item = Tools::Row.new\nrow = {{ \"item\".id }}\nrow.ti¦tle";
    assert_eq!(run("definition", inline)[0]["uri"], LIBRARY);
}

#[test]
fn changing_an_unsaved_template_changes_the_type_without_a_disk_refresh() {
    let mut server = Server::default();
    open(&mut server, LIBRARY, LIB);
    let marked = "require \"./tools\"\nrow = Tools.field(Tools::Reader.new, :selected)\nrow.ti¦tle";
    open(&mut server, CLIENT, &marked.replace('¦', ""));
    assert_eq!(query(&mut server, "definition", marked)[0]["uri"], LIBRARY);
    for (version, text, resolves) in [
        (
            2,
            LIB.replace("{{ name.id }}", "{{ name.unknown_operation }}"),
            false,
        ),
        (3, LIB.to_owned(), true),
    ] {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":LIBRARY,"version":version},"contentChanges":[{"text":text}]
        }}));
        let target = query(&mut server, "definition", marked);
        assert_eq!(target[0]["uri"] == LIBRARY, resolves, "{target}");
    }
}

#[test]
fn unsupported_or_recursing_templates_do_not_guess_a_runtime_result() {
    let templates = r#"
macro loop_a(node)
  loop_b({{ node }})
end
macro loop_b(node)
  loop_a({{ node }})
end
macro unsupported(node)
  {{ node.nonexistent_operation }}
  Tools::Row.new
end
macro malformed(node)
  {{ node }}.
end"#;
    for expr in [
        "loop_a(1)",
        "unsupported(1)",
        "malformed(1)",
        "Tools.field(1)",
    ] {
        let code = format!("{templates}\nx = {expr}\n¦x");
        assert_eq!(run("hover", &code)["contents"]["value"], "x : _", "{expr}");
    }
}
