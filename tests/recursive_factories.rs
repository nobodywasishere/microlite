use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r##"class Object
  def try(&); yield self; end
end
struct Nil
  def try(&block); self; end
end
class Node
  getter location : Location?
end
class Location
  getter name : String
end
class Link
  property url : String?
  def initialize(@url : String); end

  def self.parse(item : Node, base : String)
    if value = item.location
      parse(value, base)
    end
  end

  def self.parse(value : Location, base : String)
    return unless value.name.starts_with?(base)
    new(value.name)
  end
end
class Finder
  def initialize(@base : String); end
  def find(node)
    link = Link.parse(node, @base)
    return unless link
    link.url = "example"
    link
  end
end
class Page
  def initialize(@finder : Finder, @node : Node); end
  def link
    @finder.find(@node)
  end
end
record View, page : Page do
  ECR.def_to_s "#{__DIR__}/view.html"
end"##;

fn query(lib: &str, text: &str, method: &str) -> Value {
    let mut server = Server::default();
    let root = "file:///app";
    server.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":root}]}}));
    server.request(
        json!({"method":"microlite/file","params":{"uri":"file:///app/src/entrypoint.cr","text":lib}}),
    );
    let uri = "file:///app/src/view.html";
    let (left, right) = text.split_once('¦').unwrap();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":"html","version":1,"text":format!("{left}{right}")
        }}}),
    );
    let response = server.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri},"position":{"line":0,"character":left.encode_utf16().count()}
    }})).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn a_recursive_overload_shares_the_nullable_result_of_its_sibling() {
    let targets = query(
        LIB,
        "<% if link = page.link.try(&.u¦rl) %>OK<% end %>",
        "definition",
    );
    assert_eq!(
        targets,
        json!([{"uri":"file:///app/src/entrypoint.cr","range":{
            "start":{"line":13,"character":11},"end":{"line":13,"character":14}
        }}])
    );
    let hover = query(LIB, "<% item = page.link %><%= it¦em %>", "hover");
    assert_eq!(hover["contents"]["value"], "item : Link?", "{hover}");
}

#[test]
fn disagreement_or_missing_information_cannot_select_a_detached_overload() {
    for lib in [
        LIB.replace(
            "if value = item.location",
            "return false unless item\n    if value = item.location",
        ),
        LIB.replace(
            "if value = item.location",
            "return unknown unless item\n    if value = item.location",
        ),
        LIB.replace("return unless value.name.starts_with?(base)", ""),
        LIB.replace("new(value.name)", "parse(value, base)"),
        LIB.replace(
            "class Link",
            "class Link\n  def self.parse(value : String, base : String); false; end",
        ),
        LIB.replace(
            "class Link",
            "class Link\n  private def self.parse(value : Symbol, base : String); :other; end",
        ),
        LIB.replace(
            "class Link",
            "class Link\n  def self.parse(value : Bool, base : String, &); false; end",
        ),
    ] {
        let targets = query(&lib, "<%= page.link.try(&.u¦rl) %>", "definition");
        assert_eq!(targets, json!([]), "{lib}");
    }
}
