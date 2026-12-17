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

fn query(
    s: &mut Server,
    compact: Option<bool>,
    method: &str,
    line: usize,
    character: usize,
) -> Value {
    let mut params = json!({
        "textDocument":{"uri":"file:///app/main.cr"},
        "position":{"line":line,"character":character},
        "range":{"start":{"line":0,"character":0},"end":{"line":10,"character":3}}
    });
    if let Some(value) = compact {
        params["compactUnknowns"] = json!(value);
    }
    let response = s
        .request(json!({"id":1,"method":format!("textDocument/{method}"),"params":params}))
        .unwrap();
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
}

#[test]
fn shorthand_is_per_request_and_preserves_lookup_and_uncertainty() {
    let mut s = Server::default();
    s.request(
        json!({"id":1,"method":"initialize","params":{"workspaceFolders":[
            {"uri":"file:///app","microlite":{"compactUnknowns":false}}
        ]}}),
    );
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":"file:///app/main.cr","version":1,"text":SOURCE
        }}}),
    );
    for compact in [None, Some(false), Some(true), Some(false), None] {
        let (item, group, title) = if compact == Some(false) {
            ("Item | _", "Array(Item | Nil | _)", "String | _")
        } else {
            ("~Item", "Array(~Item?)", "~String")
        };
        let hints = query(&mut s, compact, "inlayHint", 0, 0);
        for (line, variable, ty) in [(5, "result", item), (7, "group", group), (9, "name", title)] {
            let hover = query(&mut s, compact, "hover", line, 3);
            assert_eq!(
                hover["contents"]["value"],
                format!("{variable} : {ty}"),
                "{compact:?}: {hover}"
            );
            assert!(
                hints
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|h| h["label"] == format!(": {ty}")),
                "{compact:?}: {hints}"
            );
        }
        let def = query(&mut s, compact, "definition", 5, 11);
        assert_eq!(def[0]["uri"], "file:///app/main.cr", "{def}");
        assert_eq!(def[0]["range"]["start"]["line"], 1);
        assert_eq!(
            query(&mut s, compact, "hover", 5, 11)["contents"]["value"],
            "def title : String"
        );
    }
}

#[test]
fn a_native_initialization_preference_is_overridable() {
    let mut s = Server::default();
    s.request(json!({"id":1,"method":"initialize","params":{"initializationOptions":{"compactUnknowns":false}}}));
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":"file:///app/main.cr","version":1,"text":SOURCE
        }}}),
    );
    for (compact, label) in [
        (None, "Item | _"),
        (Some(true), "~Item"),
        (None, "Item | _"),
    ] {
        assert_eq!(
            query(&mut s, compact, "hover", 5, 3)["contents"]["value"],
            format!("result : {label}")
        );
    }
}
