//! Presentation settings never feed back into semantic queries.
use microlite::Server;
use serde_json::{Value, json};

const SOURCE: &str = r#"class Item
  def title : String; "hello"; end
end
def preview(flag : Bool)
  result = flag ? Item.new : unresolved
  result.title
  group = [result, nil]
  group
  name = result.title
  name
end"#;

fn query(s: &mut Server, folder: &str, method: &str, line: usize, character: usize) -> Value {
    let response = s
        .request(
            json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":format!("file:///{folder}/main.cr")},
                "position":{"line":line,"character":character},
                "range":{"start":{"line":0,"character":0},"end":{"line":10,"character":3}}
            }}),
        )
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn shorthand_is_local_to_each_workspace_and_preserves_lookup_and_uncertainty() {
    let mut s = Server::default();
    s.request(
        json!({"id":1,"method":"initialize","params":{"workspaceFolders":[
            {"uri":"file:///default"},
            {"uri":"file:///short","microlite":{"compactUnknowns":true}},
            {"uri":"file:///long","microlite":{"compactUnknowns":false}}
        ]}}),
    );
    for folder in ["default", "short", "long"] {
        s.request(
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":format!("file:///{folder}/main.cr"),"version":1,"text":SOURCE
            }}}),
        );
    }
    for folder in ["default", "long", "short", "default"] {
        let (item, group, title) = if folder == "long" {
            ("Item | _", "Array(Item | Nil | _)", "String | _")
        } else {
            ("~Item", "Array(~Item?)", "~String")
        };
        let hints = query(&mut s, folder, "inlayHint", 0, 0);
        for (line, variable, ty) in [(5, "result", item), (7, "group", group), (9, "name", title)] {
            let hover = query(&mut s, folder, "hover", line, 3);
            assert_eq!(
                hover["contents"]["value"],
                format!("{variable} : {ty}"),
                "{folder}: {hover}"
            );
            assert!(
                hints
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|h| h["label"] == format!(": {ty}")),
                "{folder}: {hints}"
            );
        }
        let def = query(&mut s, folder, "definition", 5, 11);
        assert_eq!(def[0]["uri"], format!("file:///{folder}/main.cr"), "{def}");
        assert_eq!(def[0]["range"]["start"]["line"], 1);
        assert_eq!(
            query(&mut s, folder, "hover", 5, 11)["contents"]["value"],
            "def title : String"
        );
    }
}
