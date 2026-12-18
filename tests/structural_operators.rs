//! A compound assignment sends the underlying operator before replacing its LHS.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"module Traversal
  def peek?; end
end
class Cursor(T)
  include Traversal
  def +(offset : Int32); self; end
  def <<(offset : Int32); self; end
end
class Text
  def peek?; end
  def +(text : String); self; end
  def <<(text : String); self; end
end
class Group(T)
  include Traversal
  def +(other : Group(T)); self; end
end
class Counter
  def +(offset : Int32); self; end
  def <<(offset : Int32); self; end
end
"#;

fn query(lib: &str, marked: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{"uri":"file:///lib.cr","text":lib}}));
    let (l, r) = marked.split_once('¦').unwrap();
    let uri = "file:///main.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{l}{r}")
        }}}),
    );
    let reply = server
        .request(
            json!({"id":1,"method":format!("textDocument/{feature}"),"params":{
                "textDocument":{"uri":uri},"position":{"line":1+l.matches('\n').count(),
                "character":l.rsplit('\n').next().unwrap().encode_utf16().count()}
            }}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn check(lib: &str, body: &str, expected: Option<&str>) {
    let source = format!("def walk(it¦em)\n{body}\nend");
    let result = query(lib, &source, "hover");
    assert_eq!(
        result["contents"]["value"],
        expected.map_or_else(|| "item : _".to_owned(), |ty| format!("item : ~{ty}")),
        "{source}: {result}"
    );
}

#[test]
fn the_loop_condition_and_update_constrain_the_incoming_value() {
    let body = r#"while byte = item.peek?
    case byte
    when 0
      item += 1
    else
      break
    end
  end"#;
    check(LIB, body, Some("Cursor(_)"));
    let source = format!("def walk(item)\n{}\nend", body.replace("peek?", "pe¦ek?"));
    for calls in ["", "\nwalk(Text.new)", "\nwalk(unknown)"] {
        let locations = query(LIB, &format!("{source}{calls}"), "definition");
        assert_eq!(locations.as_array().unwrap().len(), 1, "{locations}");
        assert_eq!(locations[0]["uri"], "file:///lib.cr");
        assert_eq!(locations[0]["range"]["start"]["line"], 1);
    }
}

#[test]
fn operator_arguments_restrict_the_same_owner_as_explicit_sends() {
    for op in ["+=", "<<=", "+", "<<"] {
        check(LIB, &format!("item.peek?\nitem {op} 1"), Some("Cursor(_)"));
        check(LIB, &format!("item.peek?\nitem {op} \"abc\""), Some("Text"));
        check(LIB, &format!("item.peek?\nitem {op} false"), None);
    }
    check(LIB, "copy = item\ncopy.peek?\ncopy += 1", Some("Cursor(_)"));
}

#[test]
fn shadowing_replacement_and_logical_assignments_supply_no_operator_evidence() {
    for body in [
        "item.peek?\nitem ||= 1",
        "item.peek?\nitem &&= 1",
        "item.peek?\nother += item",
        "item.peek?\nother.each { |item| item += 1 }",
        "item.peek?\nwhile condition\nitem = other\nitem += 1\nend",
        "item.peek?\nuntil stop\nitem = other if flag\nitem += 1\nend",
        "item.peek?\nitem += unknown",
        "item += 1\nitem.peek?",
        "while item.peek?\nitem += 1 if item.is_a?(Cursor)\nend",
    ] {
        check(LIB, body, None);
    }
}

#[test]
fn an_open_slot_does_not_erase_its_enclosing_restriction() {
    let source = "def walk(it¦em, other : Group(String))\n item.peek?\n item += other\nend";
    let result = query(LIB, source, "hover");
    assert_eq!(result["contents"]["value"], "item : ~Group(_)", "{result}");
    for ty in ["T", "T | String", "Int32 | Group(T)"] {
        let lib = LIB.replace("other : Group(T)", &format!("other : {ty}"));
        check(&lib, "item.peek?\nitem += 1", None);
    }
}

#[test]
fn unrelated_owners_remain_ambiguous() {
    let other = "class Other; def peek?; end; def +(offset : Int32); end; end";
    check(&format!("{LIB}{other}"), "item.peek?\nitem += 1", None);
}
