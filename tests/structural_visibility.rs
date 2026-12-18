use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"module Devices
  class Channel
    def connect; end
    protected def send(data : String) : Bool; end
    protected getter token : String
    protected property secret : Int32
    private def internal; end
  end
end"#;

fn query(marked: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":LIB}}));
    let (before, after) = marked.split_once('¦').unwrap();
    let uri = "file:///main.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "text":format!("require \"./lib\"\n{before}{after}"), "version":1
        }}}),
    );
    let response = server
        .request(
            json!({"id":1,"method":format!("textDocument/{feature}"),"params":{
                "textDocument":{"uri":uri},"position":{"line":before.matches('\n').count()+1,
                "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
            }}),
        )
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

fn completion(source: &str, visible: bool) {
    let items = query(source, "completion");
    let has = |name: &str| {
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == name)
    };
    assert!(has("connect"), "{source}: {items}");
    for name in ["token", "secret", "secret=", "send"] {
        assert_eq!(has(name), visible, "{source}: {items}");
    }
    assert!(!has("internal"), "{source}: {items}");
}

#[test]
fn protected_accessors_cannot_identify_a_receiver() {
    for op in ["token", "secret", "secret = 1", "send(\"a\")"] {
        let source = format!("def run(ch¦annel)\n channel.{op}\nend");
        assert_eq!(
            query(&source, "hover")["contents"]["value"],
            "channel : _",
            "{source}"
        );
    }
}

#[test]
fn a_public_operation_does_not_expose_protected_methods_or_accessors() {
    for ty in ["", " : Devices::Channel"] {
        let source = format!("def run(channel{ty})\n channel.connect\n channel.HERE\nend");
        completion(&source.replace("HERE", "¦"), false);
        for op in ["to¦ken", "se¦cret", "se¦cret = 1", "se¦nd(\"a\")"] {
            let src = source.replace("HERE", op);
            assert_eq!(query(&src, "definition"), json!([]), "{src}");
            assert!(query(&src, "hover").is_null(), "{src}");
        }
    }
}

#[test]
fn protected_access_respects_inheritance_and_the_outer_namespace() {
    for class in [
        "Devices::Channel",
        "Child < Devices::Channel",
        "Devices::Net::Client",
        "Stranger",
    ] {
        let allowed = class != "Stranger";
        let source =
            format!("class {class}\n def run(channel)\n channel.connect\n channel.HERE\n end\nend");
        completion(&source.replace("HERE", "¦"), allowed);
        for op in ["to¦ken", "se¦cret = 1", "se¦nd(\"a\")"] {
            let src = source.replace("HERE", op);
            assert_eq!(
                query(&src, "definition").as_array().unwrap().len(),
                usize::from(allowed),
                "{src}"
            );
        }
    }
}
