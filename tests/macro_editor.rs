use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";
const API: &str = "file:///sdk/compiler/crystal/macros.cr";
const DOCS: &str = r#"{% skip_file unless flag?(:docs) %}
module Crystal::Macros
  # The current compiler flag.
  def flag?(name) : BoolLiteral; end
  abstract class ASTNode
    # Converts the node into an identifier.
    def id : MacroId; end
    def stringify : StringLiteral; end
    def class_name : StringLiteral; end
  end
  class MacroId < ASTNode
    def camelcase : MacroId; end
  end
  class StringLiteral < ASTNode
    def upcase : StringLiteral; end
  end
  class TypeNode < ASTNode
    def methods : ArrayLiteral(Def); end
  end
  class Def < ASTNode
    def name : MacroId; end
    def args : ArrayLiteral(Arg); end
  end
  class Arg < ASTNode
    def restriction : ASTNode; end
  end
  class ArrayLiteral < ASTNode
    def empty? : BoolLiteral; end
    def map(&) : ArrayLiteral; end
    def map_with_index(&) : ArrayLiteral; end
    def select(&) : ArrayLiteral; end
    def first : ASTNode | NilLiteral; end
    def last : ASTNode | NilLiteral; end
    def find(&) : ASTNode | NilLiteral; end
  end
  class NumberLiteral < ASTNode
    def round : NumberLiteral; end
  end
end"#;

fn send(s: &mut Server, method: &str, params: Value) -> Value {
    let reply = s
        .request(json!({"id":1, "method":method,"params":params}))
        .unwrap();
    assert!(reply["error"].is_null(), "{reply}");
    reply["result"].clone()
}

fn server() -> Server {
    let mut s = Server::default();
    send(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app"}]}),
    );
    s.index_stdlib(API, Some(DOCS), Some("file:///sdk"));
    s.index_stdlib(
        "file:///sdk/prelude.cr",
        Some("class String\n def runtime_only; end\nend\nclass ASTNode\n def unrelated; end\nend"),
        Some("file:///sdk"),
    );
    s
}

fn query(s: &mut Server, raw: &str, feature: &str) -> Value {
    let (left, right) = raw.split_once('¦').unwrap();
    send(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":MAIN,"text":format!("{left}{right}"),"version":1}}),
    );
    send(
        s,
        &format!("textDocument/{feature}"),
        json!({"textDocument":{"uri":MAIN},
        "position":{"line":left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().encode_utf16().count()}}),
    )
}

fn body(s: &mut Server, text: &str, feature: &str) -> Value {
    query(s, &format!("macro name(foo)\n  {text}\nend"), feature)
}

fn labels(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["label"].as_str().unwrap())
        .collect()
}

#[test]
fn incomplete_macro_arguments_complete_the_ast_api_with_docs_and_exact_edits() {
    let mut s = server();
    for expr in ["{{ foo.¦ }}", "{{ foo.¦", "{% foo.¦ %}", "{{ foo.¦\n}}"] {
        let items = body(&mut s, expr, "completion");
        let names = labels(&items);
        assert!(
            names.contains(&"stringify") && names.contains(&"id"),
            "{expr}: {names:?}"
        );
        assert!(!names.contains(&"unrelated") && !names.contains(&"upcase"));
        let id = &items[names.iter().position(|n| *n == "id").unwrap()];
        assert_eq!(id["detail"], "Crystal::Macros::ASTNode#id : MacroId");
        assert!(
            id["documentation"]["value"]
                .as_str()
                .unwrap()
                .contains("identifier")
        );
        assert_eq!(
            id["textEdit"]["range"],
            json!({"start":{"line":1,"character":9},"end":{"line":1,"character":9}})
        );
    }
    let partial = body(&mut s, "{{ foo.s¦tringify }}", "completion");
    assert_eq!(labels(&partial), ["stringify"]);
    assert_eq!(partial[0]["textEdit"]["range"]["end"]["character"], 18);
}

#[test]
fn definitions_and_hover_distinguish_parameters_from_macro_methods_and_globals() {
    let mut s = server();
    let arg = body(&mut s, "{{ fo¦o.id }}", "definition");
    assert_eq!(arg[0]["uri"], MAIN);
    assert_eq!(arg[0]["range"]["start"], json!({"line":0, "character":11}));
    assert_eq!(
        body(&mut s, "{{ fo¦o.id }}", "hover")["contents"]["value"],
        "foo : ASTNode"
    );
    let result = body(&mut s, "{{ foo.i¦d }}", "hover");
    let doc = result["contents"]["value"].as_str().unwrap();
    assert!(
        doc.contains("def id : MacroId") && doc.contains("identifier"),
        "{doc}"
    );
    for (expr, line) in [
        ("{{ foo.i¦d }}", 6),
        ("{{ foo.id.cam¦elcase }}", 11),
        ("{% if fl¦ag?(:a) %} yes {% end %}", 3),
        ("{{ @type.met¦hods }}", 17),
    ] {
        let hit = body(&mut s, expr, "definition");
        assert_eq!(hit[0]["uri"], API, "{expr}: {hit}");
        assert_eq!(hit[0]["range"]["start"]["line"], line, "{expr}: {hit}");
    }
}

#[test]
fn chained_results_and_loop_variables_follow_sdk_types_across_macro_tags() {
    let mut s = server();
    for (expr, name) in [
        ("{{ foo.id.¦ }}", "camelcase"),
        ("{{ foo.stringify.¦ }}", "upcase"),
        ("{{ @type.¦ }}", "methods"),
        ("{{ @type.methods.¦ }}", "empty?"),
        ("{{ @type.methods[0].¦ }}", "args"),
        (
            "{% list = @type.methods %} {% for m in list %} {{ m.¦ }} {% end %}",
            "name",
        ),
        (
            "{% for m, i in @type.methods %} {{ i.¦ }} {% end %}",
            "round",
        ),
        (
            "{% for m in @type.methods %} {% for arg in m.args %} {{ arg.¦ }} {% end %} {% end %}",
            "restriction",
        ),
        (
            "{% if foo.is_a?(StringLiteral) %} {{ foo.¦ }} {% end %}",
            "upcase",
        ),
    ] {
        let items = body(&mut s, expr, "completion");
        let names = labels(&items);
        assert!(names.contains(&name), "{expr}: {names:?}");
    }
    let id = body(&mut s, "{% n = foo.id %} {{ n¦.camelcase }}", "definition");
    assert_eq!(id[0]["range"]["start"], json!({"line":1,"character":5}));
    let names = body(
        &mut s,
        "{% if foo.is_a?(StringLiteral) %} ok {% end %} {{ foo.¦ }}",
        "completion",
    );
    assert!(!labels(&names).contains(&"upcase"));
}

#[test]
fn runtime_and_macro_methods_stay_separate_even_in_the_same_buffer() {
    let mut s = server();
    let code = r#"macro name(foo)
  {{ "hi".¦ }}
end
"hi"."#;
    let macros = query(&mut s, code, "completion");
    assert!(labels(&macros).contains(&"upcase"));
    assert!(!labels(&macros).contains(&"runtime_only"));
    let runtime = query(
        &mut s,
        &format!(
            "{}¦",
            code.replace('¦', "")
                .replace("\"hi\". }}", "\"hi\".upcase }}")
        ),
        "completion",
    );
    assert!(labels(&runtime).contains(&"runtime_only"));
    assert!(!labels(&runtime).contains(&"stringify"));
    assert_eq!(query(&mut s, "# {{ foo.¦ }}", "completion"), json!([]));
    let gone = DOCS.replace("stringify", "transformed");
    s.index_stdlib(API, Some(&gone), Some("file:///sdk"));
    let current = body(&mut s, "{{ foo.¦ }}", "completion");
    assert!(labels(&current).contains(&"transformed"));
    assert!(!labels(&current).contains(&"stringify"));
}

#[test]
fn macro_guards_use_the_sdk_type_table_and_preserve_union_members() {
    let mut s = server();
    let expr = "{% if foo.is_a?(Str¦ingLiteral | MacroId) %} ok {% end %}";
    let completions = body(&mut s, expr, "completion");
    assert_eq!(labels(&completions), ["StringLiteral"]);
    let guard = body(&mut s, expr, "definition");
    assert_eq!(guard[0]["uri"], API);
    assert_eq!(
        guard[0]["range"]["start"],
        json!({"line":13, "character":8})
    );
    assert!(
        body(&mut s, expr, "hover")["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("class StringLiteral")
    );
    for expr in ["{{ foo.is_a?(¦) }}", "{{ foo.is_a?(::¦StringLiteral) }}"] {
        let items = body(&mut s, expr, "completion");
        assert!(labels(&items).contains(&"Def"), "{expr}: {items}");
        assert!(!labels(&items).contains(&"String"));
    }
    let code = "{% if foo.is_a?(MacroId | StringLiteral) %} {{ fo¦o }} {% end %}";
    assert_eq!(
        body(&mut s, code, "hover")["contents"]["value"],
        "foo : MacroId | StringLiteral"
    );
    let items = body(&mut s, &code.replace("fo¦o", "foo.¦"), "completion");
    assert!(labels(&items).contains(&"id"));
    assert!(!labels(&items).contains(&"upcase"));
    for expr in [
        "{{ foo.is_a?(St¦ring) }}",
        "{{ foo.is_a?(Lib::Str¦ingLiteral) }}",
    ] {
        assert_eq!(body(&mut s, expr, "definition"), json!([]));
    }
    let runtime = body(&mut s, "{{ A¦STNode }}", "definition");
    assert_eq!(runtime[0]["uri"], "file:///sdk/prelude.cr");
}

#[test]
fn macro_completion_includes_macro_variables_without_unrelated_runtime_methods() {
    let mut s = server();
    let code = "def foo_runtime; end\nmacro name(foo)\n {{ fo¦ }}\nend";
    assert_eq!(labels(&query(&mut s, code, "completion")), ["foo"]);
    let same_name = code.replace("fo¦", "foo_r¦untime");
    assert_eq!(query(&mut s, &same_name, "definition"), json!([]));
    assert!(query(&mut s, &same_name, "hover").is_null());
    let items = body(&mut s, "{{ @t¦ }}", "completion");
    assert_eq!(labels(&items), ["@type", "@top_level"]);
    assert_eq!(items[0]["detail"], "TypeNode");
    assert_eq!(items[0]["textEdit"]["newText"], "@type");
    assert_eq!(items[0]["textEdit"]["range"]["start"]["character"], 5);
}

#[test]
fn macro_blocks_and_shorthand_keep_the_yielded_element_through_chains() {
    let mut s = server();
    for (expr, label) in [
        ("{{ @type.methods.map { |m| m.¦ } }}", "args"),
        ("{{ @type.methods.map(&.¦) }}", "name"),
        ("{{ @type.methods.map(&.name.¦) }}", "camelcase"),
        ("{{ @type.methods.select { |m| m.name }.first.¦ }}", "args"),
        (
            "{{ @type.methods.find(&.name).args.last.¦ }}",
            "restriction",
        ),
        ("{{ @type.methods.map(&.name).first.¦ }}", "camelcase"),
        (
            "{{ @type.methods.map { |m| m.name }.first.¦ }}",
            "camelcase",
        ),
        (
            "{{ @type.methods.map { |m| m.args.map { |a| a.¦ } } }}",
            "restriction",
        ),
        ("{{ @type.methods.map_with_index { |m, i| i.¦ } }}", "round"),
        (
            "{{ @type.methods.map_with_index { |m, i| @type.methods[i].¦ } }}",
            "name",
        ),
        ("{{ @def.¦ }}", "args"),
        ("{{ String.¦ }}", "methods"),
    ] {
        let items = body(&mut s, expr, "completion");
        assert!(
            labels(&items).contains(&label),
            "{expr}: {:?}",
            labels(&items)
        );
    }
    let code = "{{ @type.methods.map { |m| m¦.name } }}";
    assert_eq!(body(&mut s, code, "hover")["contents"]["value"], "m : Def");
    assert_eq!(
        body(&mut s, code, "definition")[0]["range"]["start"]["character"],
        26
    );
    for expr in [
        "{{ @type.methods.map(&.na¦me) }}",
        "{{ @type.methods.map { |m| m.na¦me } }}",
    ] {
        assert_eq!(
            body(&mut s, expr, "definition")[0]["range"]["start"]["line"],
            20
        );
        assert!(
            body(&mut s, expr, "hover")["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("def name : MacroId")
        );
    }
    let maybe = body(&mut s, "{% m = @type.methods.first %} {{ m¦ }}", "hover");
    assert_eq!(maybe["contents"]["value"], "m : Def | NilLiteral");
}

#[test]
fn macro_collections_preserve_syntax_kinds_and_common_methods() {
    let mut s = server();
    let sdk = DOCS.replace("    def upcase : StringLiteral; end", "    def upcase : StringLiteral; end\n    def size : NumberLiteral; end\n  end\n  class SymbolLiteral < ASTNode\n    def upcase : SymbolLiteral; end\n  end\n  class HashLiteral < ASTNode\n    def map(&) : ArrayLiteral; end");
    s.index_stdlib(API, Some(&sdk), Some("file:///sdk"));
    for (expr, kind) in [
        (r#"{{ ["one", "two"].map { |v| v¦.id } }}"#, "StringLiteral"),
        (
            r#"{{ {1 => "one"}.map { |k, v| k¦.round } }}"#,
            "NumberLiteral",
        ),
        (
            r#"{{ {1 => "one"}.map { |k, v| v¦.upcase } }}"#,
            "StringLiteral",
        ),
        (
            r#"{% for v in ["str", :sym] %}{{ v¦ }}{% end %}"#,
            "StringLiteral | SymbolLiteral",
        ),
        (
            r#"{% v = ["str", :sym].map(&.upcase)[0] %}{{ v¦ }} "#,
            "StringLiteral | SymbolLiteral",
        ),
        (
            r#"{% for k, v in {hello: "hey"} %}{{ k¦ }}{% end %}"#,
            "MacroId",
        ),
    ] {
        let hover = body(&mut s, expr, "hover");
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|v| v.ends_with(kind)),
            "{expr}: {hover}"
        );
    }
    let items = body(
        &mut s,
        r#"{{ ["str", :sym].map { |v| v.¦ } }}"#,
        "completion",
    );
    assert!(labels(&items).contains(&"upcase"));
    assert!(!labels(&items).contains(&"size"));
    let where_ = body(
        &mut s,
        r#"{{ ["str", :sym].map { |v| v.upc¦ase } }}"#,
        "definition",
    );
    assert_eq!(where_.as_array().unwrap().len(), 2);
}

#[test]
fn unclosed_macro_blocks_retain_the_inner_and_outer_bindings() {
    let mut s = server();
    for (expr, label) in [
        ("{{ @type.methods.map { |m| m.¦", "args"),
        ("{{ @type.methods.map { |m| m.¦ }}", "args"),
        ("{{ @type.methods.map { |m| foo.¦", "id"),
        ("{{ @type.methods.map(&.¦", "args"),
        ("{{ @type.methods.map(&.¦ }}", "args"),
        ("{{ foo.is_a?(Str¦ }}", "StringLiteral"),
        ("{{ @¦ }}", "@type"),
    ] {
        let items = body(&mut s, expr, "completion");
        assert!(
            labels(&items).contains(&label),
            "{expr}: {:?}",
            labels(&items)
        );
    }
}

#[test]
fn combining_macro_collections_preserves_both_sides_after_reassignment() {
    let mut s = server();
    let sdk = DOCS.replace("    def map(&)", "    def +(other : ArrayLiteral) : ArrayLiteral; end\n    def reject(&) : ArrayLiteral; end\n    def map(&)");
    s.index_stdlib(API, Some(&sdk), Some("file:///sdk"));
    let expr = "{% list = @type.methods.select(&.name)\n list = list.reject(&.name) + list.select(&.name) %}\n{% for item in list %}{{ item.¦ }}{% end %}";
    let items = body(&mut s, expr, "completion");
    assert!(labels(&items).contains(&"args"), "{items}");
    for (rhs, kind) in [("[1]", "Def | NumberLiteral"), ("unknown", "~Def")] {
        let code = format!(
            "{{% list = @type.methods + {rhs} %}} {{% for item in list %}} {{{{ it¦em }}}} {{% end %}}"
        );
        assert_eq!(
            body(&mut s, &code, "hover")["contents"]["value"],
            format!("item : {kind}")
        );
        let items = body(&mut s, &code.replace("it¦em", "item.¦"), "completion");
        assert_eq!(labels(&items).contains(&"args"), rhs == "unknown");
    }
}

#[test]
fn cached_macro_api_follows_the_installed_sdk() {
    let run = |root: &str, cache: &[u8]| {
        let mut s = Server::default();
        send(
            &mut s,
            "initialize",
            json!({"workspaceFolders":[{"uri":"file:///app"}]}),
        );
        s.load_sdk_cache(cache);
        let uri = format!("{root}/compiler/crystal/macros.cr");
        s.index_stdlib(&uri, Some(DOCS), Some(root));
        let bytes = s.finish_sdk_cache();
        let hit = body(&mut s, "{{ foo.id.cam¦elcase }}", "definition");
        assert_eq!(hit[0]["uri"], uri);
        assert_eq!(hit[0]["range"]["start"]["line"], 11);
        bytes
    };
    let bytes = run("file:///sdk", &[]).unwrap();
    assert!(run("file:///other", &bytes).is_none());
}

#[test]
fn inline_macro_statements_hint_ast_types_instead_of_runtime_types() {
    let mut s = server();
    let source = "def build
  {%
    fields = [1, 2].map do |n|
      n
    end
    fields.each do |k|
      k
    end
  %}
  1
end
result = build
";
    send(
        &mut s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":MAIN,"text":source,"version":1}}),
    );
    let hints = send(
        &mut s,
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":MAIN},"range":{"start":{"line":0,"character":0},"end":{"line":12,"character":0}}}),
    );
    for (line, start, end, name, ty) in [
        (2, 4, 10, "fields", "ArrayLiteral(NumberLiteral)"),
        (2, 28, 29, "n", "NumberLiteral"),
        (5, 20, 21, "k", "ASTNode"),
        (11, 0, 6, "result", "Int32"),
    ] {
        let hover = send(
            &mut s,
            "textDocument/hover",
            json!({"textDocument":{"uri":MAIN},"position":{"line":line,"character":start}}),
        );
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains(&format!("{name} : {ty}")),
            "{hover}"
        );
        assert!(
            hints.as_array().unwrap().iter().any(|h| h["kind"] == 1
                && h["position"] == json!({"line":line,"character":end})
                && h["label"] == format!(": {ty}")),
            "{hints}"
        );
    }
}

#[test]
fn macro_assignments_hint_each_target_and_conditions() {
    let mut s = server();
    let source = "{% begin %}
{% a, c = 1, \"s\" %}
{% end %}
{% if flag = true %}
{% end %}
{% unless other = \"s\" %}
{% end %}
";
    send(
        &mut s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":MAIN,"text":source,"version":1}}),
    );
    let hints = send(
        &mut s,
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":MAIN},"range":{"start":{"line":0,"character":0},"end":{"line":7,"character":0}}}),
    );
    let types: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 1)
        .collect();
    assert_eq!(types.len(), 4, "{hints}");
    for (line, start, end, name, ty) in [
        (1, 3, 4, "a", "NumberLiteral"),
        (1, 6, 7, "c", "StringLiteral"),
        (3, 6, 10, "flag", "BoolLiteral"),
        (5, 10, 15, "other", "StringLiteral"),
    ] {
        let hover = send(
            &mut s,
            "textDocument/hover",
            json!({"textDocument":{"uri":MAIN},"position":{"line":line,"character":start}}),
        );
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains(&format!("{name} : {ty}")),
            "{hover}"
        );
        assert!(
            types
                .iter()
                .any(|h| h["position"] == json!({"line":line,"character":end})
                    && h["label"] == format!(": {ty}")),
            "{hints}"
        );
    }
}
