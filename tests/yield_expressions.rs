use microlite::Server;
use serde_json::{Value, json};

const SDK: &str = r#"module Indexable(T)
  def [](index : Int); end
end
class Array(T)
  include Indexable(T)
  def [](range : Range) : Array(T); end
  def [](index : Int, count : Int) : Array(T); end
end
class Item
  def code : String; end
end
class Walk(T)
  def each(& : T ->); end
end
"#;

fn lookup(lib: &str, src: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":format!("{SDK}{lib}")}}));
    let uri = "file:///main.cr";
    let (left, right) = src.split_once('¦').unwrap();
    let pos = json!({"line":1+left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().encode_utf16().count()});
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":format!("require \"./lib\"\n{left}{right}")}}}));
    let response=server.request(json!({"method":format!("textDocument/{feature}"),"id":1,"params":{"textDocument":{"uri":uri},"position":pos}})).unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn an_enclosing_block_argument_can_select_the_indexer_at_a_live_yield() {
    let code = r#"class Store
  @items : Array(Item)
  def visit(walk : Walk(Int32), &)
    walk.each { |i| yield i, @items[i] }
  end
  def show(walk : Walk(Int32))
    visit(walk) { |i, item| item.co¦de }
  end
end"#;
    let hit = lookup("", code, "definition");
    assert_eq!(hit[0]["uri"], "file:///lib.cr", "{hit}");
    assert_eq!(hit[0]["range"]["start"]["line"], 9);
    let hint = lookup("", &code.replace("item.co¦de", "it¦em.code"), "hover");
    assert_eq!(hint["contents"]["value"], "item : Item");
    let slices = code.replace("Walk(Int32)", "Walk(Range(Int32, Int32))");
    assert_eq!(lookup("", &slices, "definition"), json!([]));
    let hint = lookup("", &slices.replace("item.co¦de", "it¦em.code"), "hover");
    assert_eq!(hint["contents"]["value"], "item : Array(Item)");
}

#[test]
fn a_local_helper_can_constrain_a_reader_before_yielding_its_elements() {
    let lib = r#"class List
  getter elements : Walk(Item)
end
class TupleNode
  getter elements : Walk(Item)
end
lib Foreign
  struct Header
    elements : UInt8*
  end
end"#;
    let code = r#"def visit(node)
  visit(node, node.elements, &.co¦de)
end
def visit(node, entries, &)
  entries.each { |entry| yield entry }
end"#;
    let hit = lookup(lib, code, "definition");
    assert_eq!(hit[0]["uri"], "file:///lib.cr", "{hit}");
    assert_eq!(hit[0]["range"]["start"]["line"], 9);

    // Both Crystal readers fit. Only their result is shared.
    let reader = code.replace("node.elements, &.co¦de", "node.ele¦ments, &.code");
    assert_eq!(lookup(lib, &reader, "definition"), json!([]));
}

#[test]
fn closed_yields_preserve_a_single_index_argument_and_its_overload() {
    let lib = r#"class Store(T)
  @items : Array(T)
  def visit(index, &)
    yield @items[index]
  end
  def head(&)
    item = @items[0]
    yield item
  end
end"#;
    for (expr, ty) in [
        ("head", "Item"),
        ("visit(0)", "Item"),
        ("visit(1..4)", "Array(Item)"),
    ] {
        let source = format!("Store(Item).new.{expr} {{ |item| it¦em }}");
        let hint = lookup(lib, &source, "hover");
        assert_eq!(
            hint["contents"]["value"],
            format!("item : {ty}"),
            "{expr}: {hint}"
        );
    }
    let source = "Store(Item).new.visit(missing) { |item| it¦em }";
    assert_eq!(
        lookup(lib, source, "hover")["contents"]["value"],
        "item : _"
    );
}
