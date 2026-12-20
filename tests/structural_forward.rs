use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = "file:///app/lib.cr";
const TYPES: &str = r#"class Shape
  def width; end
end
class Button < Shape
  def open?; end
  def closed?; end
end
class Door
  def open?; end
  def closed?; end
end
def external_helper(x); x.width; end"#;

fn query(marked: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":LIB, "text":TYPES}}));
    let uri = "file:///app/main.cr";
    let (before, after) = marked.split_once('¦').unwrap();
    let position = json!({"line":1 + before.matches('\n').count(),
        "character":before.rsplit('\n').next().unwrap().encode_utf16().count()});
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")
        }}}),
    );
    let reply = server
        .request(json!({"id":1, "method":format!("textDocument/{feature}"),
        "params":{"textDocument":{"uri":uri}, "position":position}}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

#[test]
fn helper_operations_intersect_with_local_requirements_independently_of_callers() {
    let source = r#"class App
  def draw(first, second)
    if first.closed? && second.open?
      paint(first, second)
    elsif first.open? && second.clo¦sed?
      render(first, second)
    end
  end

  private def paint(left, right)
    compute(left, right.width)
  end

  private def render(left, right)
    left.width
  end
end"#;
    for calls in [
        "",
        "App.new.draw(false, Door.new)",
        "App.new.draw(nil, unknown)",
    ] {
        let code = format!("{source}\n{calls}");
        let jump = query(&code, "definition");
        assert_eq!(jump.as_array().unwrap().len(), 1, "{jump}");
        assert_eq!(jump[0]["uri"], LIB);
        assert_eq!(jump[0]["range"]["start"]["line"], 5);
        let hint = query(&code.replace("second.clo¦sed?", "sec¦ond.closed?"), "hover");
        assert_eq!(hint["contents"]["value"], "second : ~Button");
    }
}

fn infer(helper: &str, operation: &str) -> Value {
    let code = format!("def draw(it¦em)\n  item.open?\n  {operation}\nend\n{helper}");
    query(&code, "hover")["contents"]["value"].clone()
}

#[test]
fn map_only_the_selected_input_including_named_slots_and_copied_values() {
    let named = "def paint(key, *, value obj); copy = obj; copy.width; end\ndef paint(key); end";
    assert_eq!(infer(named, "paint(1, value: item)"), "item : ~Button");
    assert_eq!(infer(named, "paint(item, value: other)"), "item : _");
    assert_eq!(
        infer("def paint(obj); obj.width; end", "process(paint(item))"),
        "item : ~Button"
    );
}

#[test]
fn constrain_reader_results_only_through_one_unambiguous_local_helper() {
    let hint = |argument: &str, helpers: &str| {
        let source = format!(
            "class Panel; def child : Button; end; end\n\
             class House; def child : Door; end; end\n\
             def draw(it¦em); paint(value: {argument}); end\n{helpers}"
        );
        query(&source, "hover")["contents"]["value"].clone()
    };
    assert_eq!(
        hint("item.child", "def paint(*, value); value.width; end"),
        "item : ~Panel"
    );
    for helpers in [
        "def paint(*, value); value = other; value.width; end",
        "def paint(*, value); value.width; end\ndef paint(*, value, extra = nil); end",
        "def paint(*, value); measure(value); end\ndef measure(x); x.width; end",
    ] {
        assert_eq!(hint("item.child", helpers), "item : _", "{helpers}");
    }
    let indirect = "def paint(*, value); measure(value.child); end\ndef measure(x); x.width; end";
    assert_eq!(hint("item", indirect), "item : _");
}

#[test]
fn reject_ambiguous_or_nonlocal_helpers_changed_bindings_and_indirect_calls() {
    let helper = "def paint(obj); obj.width; end";
    for statement in [
        "paint(item) if item.is_a?(Button)",
        "item = other if changed; paint(item)",
        "each { |item| paint(item) }",
        "paint(item.open?)",
        "paint(*item)",
        "draw(item)",
        "external_helper(item)",
    ] {
        assert_eq!(infer(helper, statement), "item : _", "{statement}");
    }
    for body in [
        "def paint(obj); obj = other; obj.width; end",
        "def paint(obj); obj.width if obj.responds_to?(:width); end",
        "def paint(obj); each { |obj| obj.width }; end",
        "def paint(obj); draw(obj); end",
        "def paint(obj); extra(obj); end\ndef extra(x); x.width; end",
        "def paint(obj); obj.width; end\ndef paint(obj, flag = false); end",
        "def paint(*args); args.width; end",
    ] {
        assert_eq!(infer(body, "paint(item)"), "item : _", "{body}");
    }
}
