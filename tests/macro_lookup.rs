use serde_json::{Value, json};
use uvite::Server;

const MAIN: &str = "file:///app/main.cr";
const SDK: &str = "file:///sdk/prelude.cr";

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let answer = s
        .request(json!({"id":1, "method":method, "params":params}))
        .unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["result"].clone()
}

fn lookup(sdk: &str, source: &str, query: &str) -> Value {
    let mut server = Server::default();
    rpc(
        &mut server,
        "initialize",
        json!({"workspaceFolders":[{"uri":"file:///app"}]}),
    );
    rpc(
        &mut server,
        "uvite/stdlib",
        json!({"uri":SDK, "rootUri":"file:///sdk", "text":sdk}),
    );
    let (before, after) = source.split_once('¦').unwrap();
    rpc(
        &mut server,
        "textDocument/didOpen",
        json!({"textDocument":{
            "uri":MAIN,"version":1,"text":format!("{before}{after}")
        }}),
    );
    rpc(
        &mut server,
        &format!("textDocument/{query}"),
        json!({"textDocument":{"uri":MAIN},
            "position":{"line":before.matches('\n').count(), "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
        }),
    )
}

#[test]
fn modules_can_invoke_object_macros_with_typed_declarations_and_blocks() {
    let sdk = r#"class Object
  macro cached(decl, &constructor)
    {% raise "expected a declaration" unless decl.is_a?(TypeDeclaration) %}
    {% name = decl.var.id %}
    {% slot = "cell_#{@type.name.gsub(/:/, "_")}__#{name}".id %}
    def self.{{name}} : {{decl.type}}
      {{ yield }}
    end
    def self.{{slot}}; end
  end
end
module App::Registry
  cached(current : ::App::Store) do
    ::App::Store.new
  end
end"#;
    let hit = lookup(sdk, "App::Registry.cur¦rent", "definition");
    assert_eq!(hit[0]["uri"], SDK, "{hit}");
    assert_eq!(hit[0]["range"]["start"], json!({"line":12, "character":2}));
    let hover = lookup(sdk, "App::Registry.cur¦rent", "hover");
    assert_eq!(
        hover["contents"]["value"],
        "def self.current : ::App::Store"
    );
    assert_eq!(
        lookup(
            sdk,
            "App::Registry.cell_App__Registry__cur¦rent",
            "definition"
        )[0]["uri"],
        SDK
    );
}

const MARK: &str = r#"class Object
  macro mark(name)
    def self.{{name.id}} : String; ""; end
  end
end
macro mark(name)
  def self.{{name.id}} : Symbol; :global; end
end
module Layer
  macro mark(name)
    def self.{{name.id}} : Int32; 1; end
  end
end"#;

#[test]
fn object_is_an_implicit_module_fallback_after_local_and_included_macros() {
    for (setup, ty) in [
        ("", "String"),
        ("include Layer", "Int32"),
        ("macro mark(first, second)\nend", "String"),
        (
            "macro mark(name)\n def self.{{name.id}} : Bool; true; end\nend",
            "Bool",
        ),
    ] {
        let source = format!("module Model\n {setup}\n mark :tag\nend\nModel.ta¦g");
        let value = lookup(MARK, &source, "hover");
        assert_eq!(
            value["contents"]["value"],
            format!("def self.tag : {ty}"),
            "{source}: {value}"
        );
    }
}

#[test]
fn fallback_does_not_leak_to_explicit_calls_or_override_a_method_or_macro() {
    for call in [
        "Other.mark :tag",
        "self.mark :tag",
        "def self.mark(name); end\n mark :tag",
        "macro mark(name)\n {{ name.unknown_operation }}\n end\n mark :tag",
    ] {
        let source = format!("module Other; end\nmodule Model\n {call}\nend\nModel.ta¦g");
        assert_eq!(lookup(MARK, &source, "definition"), json!([]), "{source}");
    }
}
