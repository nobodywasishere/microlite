use microlite::Server;
use serde_json::{Value, json};

fn ask(source: &str, feature: &str) -> Value {
    let uri = "file:///model.cr";
    let (left, right) = source.split_once('¦').unwrap();
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{left}{right}")
        }}}),
    );
    let response = server.request(json!({"method":format!("textDocument/{feature}"),"id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn a_self_restriction_refers_to_the_instance_even_inside_a_class_method() {
    for (decl, receiver) in [
        ("class", ""),
        ("class", "self."),
        ("struct", ""),
        ("module", ""),
    ] {
        let code = format!(
            r#"{decl} Graph::Node
  def label : String; end
  def self.label : Bool; end
  def {receiver}test(other : self)
    other.la¦bel
  end
end"#
        );
        let hit = ask(&code, "definition");
        assert_eq!(
            hit[0]["range"]["start"],
            json!({"line":1,"character":6}),
            "{code}: {hit}"
        );
    }
    let code = r#"class Graph
  def label : String; end
end
def Graph.test(other : self)
  other.la¦bel
end"#;
    assert_eq!(ask(code, "definition")[0]["range"]["start"]["line"], 1);
}

#[test]
fn a_lexical_self_survives_nested_types_and_forwarding_in_an_uncalled_generic() {
    let code = r#"class Graph::Node(T)
  def label : String; end
  def join(other : self)
    visit(other)
  end
  def visit(item)
    item.la¦bel
  end
end
class Other
  def label; end
end"#;
    // The call in join passes a node. Without it, either class could match.
    assert_eq!(ask(code, "definition")[0]["range"]["start"]["line"], 1);
    assert_eq!(
        ask(&code.replace("visit(other)", ""), "definition"),
        json!([])
    );
    let restricted = code.replace("def visit(item)", "def visit(item : self)");
    assert_eq!(
        ask(&restricted, "definition")[0]["range"]["start"]["line"],
        1
    );
    let call = code
        .replace("visit(other)", "vis¦it(other)")
        .replace("la¦bel", "label");
    assert_eq!(
        ask(&call, "hover")["contents"]["value"],
        "def visit(item) : String"
    );
    let code = "class Graph::Node\n def collect(nodes : Array(self?))\n no¦des\n end\nend";
    assert_eq!(
        ask(code, "hover")["contents"]["value"],
        "nodes : Array(Graph::Node?)"
    );
}

#[test]
fn a_mixin_does_not_choose_an_arbitrary_including_type() {
    let code = r#"module Paint
  def blend(other : self)
    other.br¦ush
  end
end
class Artist
  include Paint
  def brush; end
end"#;
    assert_eq!(ask(code, "definition"), json!([]));
}
