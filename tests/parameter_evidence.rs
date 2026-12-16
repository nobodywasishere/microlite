use serde_json::{Value, json};
use uvite::Server;

const BASE: &str = r#"module Draw
  class Canvas
    def pixels : Int32; 1; end
  end
  class Shape; end
  class Circle < Shape; end
  class Square < Shape; end
  alias Glyph = Circle | Square

  class Painter
    def paint(canvas : Canvas, item : Shape, *opts); end
  end
end"#;

fn lookup(lib: &str, source: &str, feature: &str) -> Value {
    let mut server = Server::default();
    server.request(json!({"method":"uvite/file","params":{"uri":"file:///lib.cr", "text":lib}}));
    let uri = "file:///main.cr";
    let (before, after) = source.split_once('¦').unwrap();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{before}{after}\n")
        }}}),
    );
    let reply=server.request(json!({"method":format!("textDocument/{feature}"), "id":1,"params":{
        "textDocument":{"uri":uri}, "position":{"line":1+before.matches('\n').count(), "character":before.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn helper(restriction: &str, expression: &str) -> String {
    format!(
        r#"class Preview < Draw::Painter
  def paint(canvas, item : {restriction})
    check(canvas, item)
  end
  private def check(target, item)
    draw(target, item)
  end
  private def draw(buffer, item)
    {expression}
  end
end"#
    )
}

#[test]
fn inherited_evidence_survives_a_union_restriction_and_local_forwarding() {
    for restriction in [
        "Draw::Circle | Draw::Square",
        "Draw::Glyph",
        "Union(Draw::Circle, Draw::Square)",
    ] {
        let code = helper(restriction, "buf¦fer");
        let hint = lookup(BASE, &code, "hover");
        assert_eq!(
            hint["contents"]["value"], "buffer : Draw::Canvas | ?",
            "{code}: {hint}"
        );
        let call = helper(restriction, "buffer.pix¦els");
        let target = lookup(BASE, &call, "definition");
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{code}: {target}");
        assert_eq!(target[0]["range"]["start"], json!({"line":2,"character":8}));
    }
}

#[test]
fn a_partial_or_conflicting_parent_restriction_cannot_supply_an_unrelated_type() {
    for restriction in ["Draw::Circle | String", "Draw::Square?", "String | Bool"] {
        let code = helper(restriction, "buffer.pix¦els");
        assert_eq!(lookup(BASE, &code, "definition"), json!([]), "{code}");
    }
    let lib = BASE.replace(
        "class Painter",
        "class Painter\n    def paint(canvas : String, item : Circle); end",
    );
    let code = helper("Draw::Circle | Draw::Square", "buf¦fer");
    assert!(lookup(&lib, &code, "hover").is_null(), "{code}");
}

#[test]
fn disjoint_overloads_take_only_calls_with_matching_arity_labels_and_block() {
    for (other, second) in [
        ("target, item", "draw(false, 0)"),
        ("target, *, mode", "draw(false, mode: 0)"),
        ("target, &", "draw(false) { 0 }"),
    ] {
        let code = format!(
            r#"class Preview
  def paint(canvas : Draw::Canvas)
    draw(canvas)
    {second}
  end
  private def draw(target)
    target.pix¦els
  end
  private def draw({other}); end
end"#
        );
        let target = lookup(BASE, &code, "definition");
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{code}: {target}");
        assert_eq!(target[0]["range"]["start"], json!({"line":2,"character":8}));
    }
}

#[test]
fn overloads_keep_unresolved_arguments_but_never_guess_between_compatible_shapes() {
    let code = r#"def draw(target); tar¦get; end
def draw(target, mode); end
def run(canvas : Draw::Canvas)
  draw(canvas)
  draw(unresolved)
  draw(false, 0)
end"#;
    let hint = lookup(BASE, code, "hover");
    assert_eq!(
        hint["contents"]["value"], "target : Draw::Canvas | ?",
        "{hint}"
    );
    for other in ["target, mode = true", "target, *opts", "target : String"] {
        let code = format!(
            "def draw({other}); end\ndef draw(target); tar¦get; end\ndef run(canvas : Draw::Canvas); draw(canvas); end"
        );
        assert!(lookup(BASE, &code, "hover").is_null(), "{code}");
    }
}
