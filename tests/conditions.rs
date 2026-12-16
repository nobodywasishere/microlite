use serde_json::{Value, json};
use uvite::Server;

const LIB: &str = r#"class User
  def ready? : Bool; true; end
end
def find : User?; nil; end
class Context
  def [](key : String) : User?; nil; end
end
def scan(& : User? ->); end
"#;

fn query(method: &str, marked: &str) -> Value {
    let mut s = Server::default();
    let uri = "file:///app.cr";
    let (before, after) = marked.split_once('¦').unwrap();
    s.request(json!({"method":"uvite/file","params":{"uri":"file:///lib.cr", "text":LIB}}));
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")
        }}}),
    );
    let result = s
        .request(
            json!({"id":1, "method":format!("textDocument/{method}"),"params":{
                "textDocument":{"uri":uri},"position":{
                    "line":before.matches('\n').count()+1,
                    "character":before.rsplit('\n').next().unwrap().encode_utf16().count()
                }
            }}),
        )
        .unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

#[test]
fn assignment_is_visible_in_the_rest_of_the_condition_and_its_body() {
    let source = "if ((ctx = Context.new[\"ctx\"])) && !ctx.ready?\n  ctx.ready?\nend";
    for marked in [
        source.replace("!ctx", "!c¦tx"),
        source.replace("  ctx", "  c¦tx"),
    ] {
        let local = query("definition", &marked);
        assert_eq!(local[0]["uri"], "file:///app.cr");
        assert_eq!(local[0]["range"]["start"], json!({"line":1, "character":5}));
        assert_eq!(query("hover", &marked)["contents"]["value"], "ctx : User");
    }
    let member = query("definition", &source.replace("!ctx.ready?", "!ctx.re¦ady?"));
    assert_eq!(member[0]["uri"], "file:///lib.cr");
    let choices = query("completion", &source.replace("  ctx.ready?", "  ctx.¦"));
    assert!(
        choices
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "ready?")
    );
}

#[test]
fn only_truthy_paths_remove_nil() {
    for source in [
        "(x = find) && x.re¦ady?",
        "if (x = find) && # comment\n x.re¦ady?\nend",
        "if (x = find) && ((y = find)) && x.ready?\n y.re¦ady?\nend",
        "if (x = find) && (ready || other)\n x.re¦ady?\nend",
        "unless !(x = find)\n x.re¦ady?\nend",
        "if other\nelsif x = find\n x.re¦ady?\nend",
        "while x = find\n x.re¦ady?\nend",
        "(x = find) ? x.re¦ady? : false",
        "def check(x : User?)\n x.re¦ady? if x\nend",
        "def check(x : User?)\n if x\n x.re¦ady?\n end\nend",
    ] {
        assert_eq!(
            query("definition", source)[0]["uri"],
            "file:///lib.cr",
            "{source}"
        );
    }
    for source in [
        "(x = find) || x.re¦ady?",
        "if (x = find) || other\n x.re¦ady?\nend",
        "if other || (x = find)\n x.re¦ady?\nend",
        "if (x = find) && other\nelse\n x.re¦ady?\nend",
        "if !(x = find)\n x.re¦ady?\nend",
        "unless (x = find)\n x.re¦ady?\nend",
        "x = find\nif foo(x)\n x.re¦ady?\nend",
        "x = find\nx.re¦ady? if x || other",
    ] {
        assert_eq!(query("definition", source), json!([]), "{source}");
    }
    assert_eq!(
        query("hover", "(x = find) || ¦x")["contents"]["value"],
        "x : User?"
    );
}

#[test]
fn nearest_binding_wins_and_conditions_never_leak_into_unrelated_scopes() {
    for source in [
        "if x = find\n x = find\n x.re¦ady?\nend",
        "if x = find\n scan { |x| x.re¦ady? }\nend",
        "x = find\nscan { |x| x.re¦ady? } if x",
        "if x = find\nend\ndef unrelated\n x.re¦ady?\nend",
        "if x.re¦ady? && (x = find)\nend",
        "if (x = x.re¦ady?)\nend",
    ] {
        assert_eq!(query("definition", source), json!([]), "{source}");
    }
    let source = "if (x = find) && (x = find)\n ¦x\nend";
    assert_eq!(
        query("definition", source)[0]["range"]["start"]["character"],
        18
    );
}
