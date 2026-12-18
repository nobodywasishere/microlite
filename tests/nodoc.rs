//! Completion filters declarations by their source shard, never the receiver's name.
use microlite::Server;
use serde_json::{Value, json};

const APP: &str = "file:///app/main.cr";
const SHARD: &str = "file:///app/lib/client/src/client.cr";

fn file(server: &mut Server, uri: &str, text: &str) {
    server.request(json!({"method":"microlite/file","params":{"uri":uri,"text":text}}));
}

fn query(server: &mut Server, uri: &str, source: &str, method: &str) -> Value {
    let (left, right) = source.split_once('¦').unwrap();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":format!("{left}{right}")}
    }}));
    let result = server
        .request(json!({"id":1, "method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":uri},"position":{
                "line":left.matches('\n').count(),
                "character":left.rsplit('\n').next().unwrap().encode_utf16().count()
            }}
        }))
        .unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

fn labels(server: &mut Server, uri: &str, source: &str) -> Vec<String> {
    let mut labels: Vec<_> = query(server, uri, source, "completion")
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_owned())
        .collect();
    labels.sort();
    labels
}

#[test]
fn reopening_a_dependency_only_reveals_the_local_members_and_overrides() {
    let mut s = Server::default();
    file(
        &mut s,
        SHARD,
        r#"
class Client
  # :nodoc:
  def debug; end
  # :nodoc:
  def internal; end
  # :nodoc:
  def inspect_data(secret : String); end
  def connect; end
end"#,
    );
    let patch = r#"require "./lib/client/src/client"
class Client
  # :nodoc:
  def debug; end
  # :nodoc:
  def local; end
  def inspect_data(id : Int32); end
end"#;
    let source = format!("{patch}\nClient.new.¦");
    let items = query(&mut s, APP, &source, "completion");
    let inspect = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["label"] == "inspect_data")
        .unwrap();
    assert_eq!(inspect["detail"], "def inspect_data(id : Int32)");
    assert_eq!(
        labels(&mut s, APP, &source),
        ["connect", "debug", "inspect_data", "local"]
    );
    let sibling = "file:///app/lib/client/spec/client_spec.cr";
    assert_eq!(
        labels(&mut s, sibling, "require \"../src/client\"\nClient.new.¦"),
        ["connect", "debug", "inspect_data", "internal"]
    );
    let external = "file:///app/lib/other/src/other.cr";
    assert_eq!(
        labels(&mut s, external, "require \"../../../main\"\nClient.new.¦"),
        ["connect", "inspect_data"]
    );
    let call = format!("{patch}\nClient.new.inter¦nal");
    assert_eq!(query(&mut s, APP, &call, "definition")[0]["uri"], SHARD);
    assert!(
        query(&mut s, APP, &call, "hover")["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("def internal")
    );
}

#[test]
fn hidden_declarations_are_filtered_before_union_intersection_and_constructor_selection() {
    let mut s = Server::default();
    file(
        &mut s,
        SHARD,
        r#"
class Alpha
  def shared; end
  def mixed; end
  # :nodoc:
  def initialize(secret : Int32); end
  def initialize(public : String); end
end
class Beta
  def shared; end
  # :nodoc:
  def mixed; end
  # :nodoc:
  def initialize(value : Int32); end
end"#,
    );
    let header = "require \"./lib/client/src/client\"";
    for ty in ["Alpha | Beta", "Beta | Alpha"] {
        let source = format!("{header}\ndef probe(v : {ty})\n  v.¦\nend");
        assert_eq!(labels(&mut s, APP, &source), ["shared"]);
    }
    let items = query(&mut s, APP, &format!("{header}\nAlpha.¦"), "completion");
    assert_eq!(items[0]["label"], "new");
    assert_eq!(items[0]["detail"], "def initialize(public : String)");
    assert!(labels(&mut s, APP, &format!("{header}\nBeta.¦")).is_empty());
}

#[test]
fn namespace_constants_top_level_macros_generated_members_and_implicit_calls() {
    let mut s = Server::default();
    let source = r#"
# :nodoc:
def internal_func; end
# :nodoc:
macro internal_macro
end
def internal_public; end
module API
  # :nodoc:
  INTERNAL = 42
  INFO = 0
  # :nodoc:
  class Inner
    def internal; end
  end
end
class Client
  # :nodoc:
  def internal_data; end
  # :nodoc:
  property internal_id : Int32
  # :nodoc:
  def self.internal_config; end
  macro generate
    def internal_generated; end
  end
  # :nodoc:
  generate
  def internal_open; end
end"#;
    file(&mut s, SHARD, source);
    let header = "require \"./lib/client/src/client\"";
    let mut external = |body: &str| labels(&mut s, APP, &format!("{header}\n{body}"));
    assert_eq!(external("internal_¦"), ["internal_public"]);
    assert_eq!(external("API::I¦"), ["INFO"]);
    assert!(external("API::i¦").is_empty());
    assert!(external("API::Inner.new.in¦").is_empty());
    assert!(external("Client.internal_¦").is_empty());
    assert_eq!(external("Client.new.internal_¦"), ["internal_open"]);
    assert_eq!(
        external("class Client\n def test\n internal_¦\n end\nend"),
        ["internal_open", "internal_public"]
    );
    let mut local = |body: &str| {
        labels(
            &mut s,
            "file:///app/lib/client/test.cr",
            &format!("require \"./src/client\"\n{body}"),
        )
    };
    assert_eq!(
        local("internal_¦"),
        ["internal_func", "internal_macro", "internal_public"]
    );
    assert_eq!(local("API::I¦"), ["INFO", "INTERNAL", "Inner"]);
    assert_eq!(
        local("Client.new.internal_¦"),
        [
            "internal_data",
            "internal_generated",
            "internal_id",
            "internal_id=",
            "internal_open"
        ]
    );
}

#[test]
fn sdk_internals_stay_local_and_unsaved_edits_recheck_the_marker() {
    let mut s = Server::default();
    let sdk = "file:///app/vendor/crystal/";
    let lib = format!("{sdk}prelude.cr");
    let text = "class String\n # :nodoc:\n def test_internal; end\n def test_public; end\nend";
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}));
    s.request(json!({"method":"microlite/stdlib","params":{"rootUri":sdk,"uri":lib,"text":text}}));
    let code = "\"\".test_¦";
    assert_eq!(labels(&mut s, APP, code), ["test_public"]);
    assert_eq!(
        labels(&mut s, &format!("{sdk}string.cr"), code),
        ["test_internal", "test_public"]
    );
    s.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":lib,"version":1,"text":text}
    }}));
    for (version, update, expected) in [
        (
            2,
            text.replace("# :nodoc:", ""),
            vec!["test_internal", "test_public"],
        ),
        (3, text.to_string(), vec!["test_public"]),
    ] {
        s.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":lib,"version":version},"contentChanges":[{"text":update}]
        }}));
        assert_eq!(labels(&mut s, APP, code), expected);
    }
}
