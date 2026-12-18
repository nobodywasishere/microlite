//! Request a real LSP hover at every character of every parsed symbol in one
//! Crystal file. Literal and macro template text are opaque to the parser.
use std::collections::{BTreeMap, VecDeque};

use microlite::{Server, SpanExt, document::Document, parser};
use serde_json::json;

const SOURCE: &str = include_str!("fixtures/hover.cr");
const URI: &str = "file:///app/main.cr";

// The source also builds against Crystal's prelude. Only provide the declarations
// used here so the suite is independent of the installed compiler and its version.
fn server() -> Server {
    let mut server = Server::default();
    let prelude = r#"
class String
end
struct Bool
end
struct Int32
  def +(other : Int32) : Int32; self; end
  def <(other : Int32) : Bool; false; end
end
class Exception
end
struct Proc
  def call(*args : *T) : R; end
end
struct NamedTuple
  def [](key : Symbol | String); end
end
class Array(T)
  def [](index : Int32) : T; end
  def <<(entry : T) : self; self; end
  def size : Int32; 0; end
  def each(&block : T ->)
    yield self[0]
  end
  def map(&block : T -> U) : Array(U) forall U
    [yield self[0]]
  end
end
"#;
    let macros =
        "module Crystal::Macros\n  abstract class ASTNode\n    def id : MacroId; end\n  end\nend";
    for (path, text) in [
        ("prelude.cr", prelude),
        ("compiler/crystal/macros.cr", macros),
    ] {
        server.request(json!({"method":"microlite/stdlib","params":{
            "rootUri":"file:///sdk", "uri":format!("file:///sdk/{path}"), "text":text
        }}));
    }
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"version":1,"text":SOURCE
        }}}),
    );
    server
}

// Walk syntax directly so missing entries in the index don't hide misses.
fn symbols(doc: &Document) -> Vec<(&str, std::ops::Range<usize>)> {
    let mut symbols = Vec::new();
    let mut cursor = doc.tree.walk();
    'walk: loop {
        let node = cursor.node();
        if matches!(
            node.kind(),
            "identifier" | "instance_var" | "class_var" | "constant" | "self" | "operator"
        ) || node.kind() == "yield" && !node.is_named()
        {
            // A path can be one node. Shorthand calls include the leading dot.
            let mut byte = node.start_byte();
            for segment in doc.source(node).split("::") {
                let name = if node.kind() == "identifier" {
                    segment.trim_start_matches('.')
                } else {
                    segment
                };
                if !name.is_empty() {
                    symbols.push((name, byte..byte + segment.len()));
                }
                byte += segment.len() + 2;
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    symbols
}

#[test]
fn hover_every_symbol() {
    // Each line gives a count, spelling and exact signature. For the same
    // spelling, successive runs apply in source order. A dash requires no hover
    // for syntax-only operators (compound assignment and range delimiters).
    let mut expected = BTreeMap::<_, VecDeque<_>>::new();
    for line in include_str!("fixtures/hover.txt").lines() {
        let (count, rest) = line.split_once(' ').unwrap();
        let (name, signature) = rest.split_once(' ').unwrap();
        expected
            .entry(name)
            .or_default()
            .extend(std::iter::repeat_n(signature, count.parse().unwrap()));
    }

    let mut server = server();
    let doc = Document::new(&mut parser(), SOURCE.to_owned(), 1);
    assert!(!doc.tree.root_node().has_error(), "invalid hover fixture");
    let mut failures = vec![];
    for (name, range) in symbols(&doc) {
        let want = expected.get_mut(name).and_then(VecDeque::pop_front);
        let span = doc.byte_span(range.start, range.end).json();
        let start = range.end - name.len();
        for (offset, _) in name.char_indices() {
            let pos = doc.byte_span(start + offset, start + offset);
            let response = server
                .request(json!({
                    "id":1,"method":"textDocument/hover","params":{
                        "textDocument":{"uri":URI},"position":pos.json()["start"]
                    }
                }))
                .unwrap();
            assert!(response.get("error").is_none(), "{response}");
            let hover = &response["result"];
            let got = if hover.is_null() {
                "-"
            } else {
                hover["contents"]["value"].as_str().unwrap()
            };
            let line = pos.start.line + 1;
            let col = pos.start.character + 1;
            if Some(got) != want {
                failures.push(format!(
                    "{line}:{col} {name}: wanted {}, got {got}",
                    want.unwrap_or("<unlisted>")
                ));
                break;
            }
            if !hover.is_null() && hover["range"] != span {
                failures.push(format!(
                    "{line}:{col} {name}: wanted {span}, got {}",
                    hover["range"]
                ));
                break;
            }
        }
    }
    for (name, unused) in expected {
        if !unused.is_empty() {
            failures.push(format!("{name}: unvisited occurrences {unused:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} hover failures\n{}",
        failures.len(),
        failures.join("\n")
    );
}
