//! The only open file is the client. Its method is never called.
use microlite::Server;
use serde_json::{Value, json};

const MENU: &str = "file:///app/menu.cr";
const MAIN: &str = "file:///app/main.cr";

fn query(body: &str, client: &str, method: &str) -> Value {
    let mut server = Server::default();
    let source = format!(
        r#"class Label
  def human
    "ok"
  end
  def self.lookup(id : Int32); "name"; end
  def self.lookup(name : String); 1; end
end
class Menu
  def self.pick(n : Int32)
    {body}
  end
end"#
    );
    server.request(json!({"method":"microlite/file","params":{"uri":MENU,"text":source}}));
    let (before, after) = client.split_once('¦').unwrap();
    let text = format!("require \"./menu\"\ndef inspect_menu\n{before}{after}\nend");
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":MAIN,"version":1,"text":text}
    }}));
    let reply = server.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":MAIN},
        "position":{"line":2 + before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn branches(value: &str, fallback: &str) -> String {
    let mut body = String::from("case n\n");
    for i in 0..9 {
        body.push_str(&format!("when {i} then {value}\n"));
    }
    format!("{body}{fallback}\nend")
}

fn result(body: &str, expected: &str) {
    let hover = query(body, "item = Menu.pick(2)\nit¦em", "hover");
    assert_eq!(
        hover["contents"]["value"],
        format!("item : {expected}"),
        "{body}\n{hover}"
    );
}

#[test]
fn repeated_constructors_preserve_cross_file_navigation_and_completion() {
    let body = branches("Label.new", "else Label.new");
    result(&body, "Label");
    let call = "Menu.pick(2).hu¦man";
    let hover = query(&body, call, "hover");
    assert_eq!(hover["contents"]["value"], "def human : String");
    let hits = query(&body, call, "definition");
    assert_eq!(hits.as_array().unwrap().len(), 1, "{hits}");
    assert_eq!(hits[0]["uri"], MENU);
    assert_eq!(hits[0]["range"]["start"], json!({"line":1, "character":6}));
    let completions = query(&body, "Menu.pick(2).¦", "completion");
    assert!(
        completions
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["label"] == "human"),
        "{completions}"
    );
}

#[test]
fn joins_retain_different_exits_nil_and_unknown_regardless_of_order() {
    result(&branches("42", "else :other"), "Int32 | Symbol");
    result(&branches("\"name\"", ""), "String?");
    result(&branches("42", "else mystery(42)"), "~Int32");
    result(&branches("mystery(42)", "else 42"), "~Int32");
}

#[test]
fn distinct_overload_inputs_are_preserved_across_duplicate_calls() {
    result(
        &branches("Label.lookup(1)", "else Label.lookup(\"name\")"),
        "Int32 | String",
    );
}

#[test]
fn reaching_writes_join_by_value_at_a_local_read() {
    let mut body = String::from("value = :first\n");
    for i in 0..9 {
        body.push_str(&format!("value = {i} if n == {i}\n"));
    }
    body.push_str("value");
    result(&body, "Int32 | Symbol");
}
