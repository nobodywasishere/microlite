// Both spellings must reach the same closed-file declarations.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = "file:///types.cr";
const URI: &str = "file:///main.cr";
const TYPES: &str = r#"struct Pointer(T)
  def value : T; end
end
struct StaticArray(T, N)
  def first : T; end
end
module Data
  class Entry
    def id : Int32; end
  end
  alias Handle = Entry*
  class Buffer(T, N)
    def data : T*[N]; end
    def lookup(p : T*) : Int32; end
    def lookup(p : String*) : String; end
  end
end
def consume(value : Data::Entry*) : Int32; end
def consume(value : String*) : String; end
"#;

fn query(source: &str, method: &str) -> Value {
    let mut s = Server::default();
    s.request(json!({"method":"microlite/file","params":{"uri":LIB,"text":TYPES}}));
    let code = format!("require \"./types\"\n{source}");
    let (left, _) = code.split_once('¦').unwrap();
    let pos = json!({"line":left.matches('\n').count(), "character":left.rsplit('\n').next().unwrap().encode_utf16().count()});
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI, "text":code.replace('¦', ""), "version":1
        }}}),
    );
    let result = s.request(json!({"method":format!("textDocument/{method}"),"id":1,"params":{
        "textDocument":{"uri":URI},"position":pos,"range":{"start":{"line":0,"character":0},"end":pos}
    }})).unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

fn hover(code: &str, expected: &str) {
    assert_eq!(
        query(code, "hover")["contents"]["value"],
        expected,
        "{code}"
    );
}

fn resolves(code: &str, line: usize) {
    let hits = query(code, "definition");
    assert_eq!(hits.as_array().unwrap().len(), 1, "{code}: {hits}");
    assert_eq!(hits[0]["uri"], LIB, "{code}");
    assert_eq!(hits[0]["range"]["start"]["line"], line, "{code}");
}

#[test]
fn shorthand_restrictions_aliases_and_casts_preserve_the_pointee() {
    for ty in ["Data::Entry*", "Pointer(Data::Entry)", "Data::Handle"] {
        resolves(&format!("def run(p : {ty})\n  p.va¦lue\nend"), 1);
        resolves(&format!("def run(p : {ty})\n  p.value.i¦d\nend"), 8);
        resolves(&format!("def run(p : {ty})\n  con¦sume(p)\nend"), 17);
    }
    resolves("def run(p)\n  p.as(Data::Entry**).value.value.i¦d\nend", 8);
    hover(
        "def run(p : Data::Entry**)\n  ¦p\nend",
        "p : Pointer(Pointer(Data::Entry))",
    );
    hover(
        "def run(p : Data::Entry*?)\n  ¦p\nend",
        "p : Pointer(Data::Entry)?",
    );
    hover(
        "def run(p : (Data::Entry | String)*)\n  ¦p\nend",
        "p : Pointer(Data::Entry | String)",
    );
}

#[test]
fn array_lengths_and_element_types_specialize_independently() {
    for (ty, expected) in [
        ("Data::Entry*[4]", "StaticArray(Pointer(Data::Entry), 4)"),
        ("Data::Entry[4]*", "Pointer(StaticArray(Data::Entry, 4))"),
        ("UInt8[3][2]", "StaticArray(StaticArray(UInt8, 3), 2)"),
        ("Array(UInt8*)[8]", "StaticArray(Array(Pointer(UInt8)), 8)"),
    ] {
        hover(
            &format!("def run(a : {ty})\n ¦a\nend"),
            &format!("a : {expected}"),
        );
    }
    resolves("def run(a : Data::Entry[2]*)\n  a.value.fi¦rst\nend", 4);
    resolves("def run(a : Data::Entry[2]*)\n  a.value.first.i¦d\nend", 8);
    let run = |expr: &str| {
        format!("def run(b : Data::Buffer(Data::Entry, 4), p : Data::Entry*)\n  {expr}\nend")
    };
    hover(
        &run("data = b.data\n ¦data"),
        "data : StaticArray(Pointer(Data::Entry), 4)",
    );
    resolves(&run("b.data.first.value.i¦d"), 8);
    resolves(&run("b.look¦up(p)"), 13);
}

#[test]
fn address_of_flows_through_bindings_completions_and_inlay_hints() {
    resolves("def run(x : Data::Entry)\n  pointerof(x).value.i¦d\nend", 8);
    resolves("x = uninitialized Data::Entry\npointerof(x).va¦lue", 1);
    resolves("X = 1\npointerof(X).va¦lue", 1);
    resolves(
        "class Store\n @item : Data::Entry\n def run\n pointerof(@item).value.i¦d\n end\nend",
        8,
    );
    let hints = query("x = 1\np = pointerof(x)\ny = p.value\n¦", "inlayHint");
    for (line, label) in [(2, ": Pointer(Int32)"), (3, ": Int32")] {
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["label"] == label && h["position"]["line"] == line),
            "{hints}"
        );
    }
    hover("def run(x)\n p = pointerof(x)\n ¦p\nend", "p : Pointer(_)");
    let items = query("x = 1\npointerof(x).¦", "completion");
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "value"),
        "{items}"
    );
    for arg in ["1", "Data::Entry", "unknown", "Data::Entry.new"] {
        assert_eq!(
            query(&format!("pointerof({arg}).va¦lue"), "definition"),
            json!([])
        );
    }
}

#[test]
fn an_open_argument_does_not_exclude_a_nested_bottom_specialization() {
    let api = r#"struct Pointer(T)
  def transfer(other : Pointer(T), size : Int); end
  def transfer(other : Pointer(NoReturn), size : Int); end
end"#;
    let send = |ty: &str, calls: &str| {
        let source = format!(
            "{api}
def transfer_bytes(source{ty})
  raw = uninitialized UInt32
  pointerof(raw).as(UInt8*).tra¦nsfer(source, 4)
end
{calls}"
        );
        query(&source, "definition")
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["range"]["start"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    // Bottom as an element type does not make the enclosing value unreachable.
    assert_eq!(send(" : UInt8*", ""), [2]);
    assert_eq!(send(" : Pointer(NoReturn)", ""), [3]);
    for calls in [
        "",
        "transfer_bytes(Pointer(UInt8).null)",
        "transfer_bytes(Pointer(NoReturn).null)",
    ] {
        assert_eq!(send("", calls), [2, 3], "{calls}");
    }
}

#[test]
fn grouped_proc_lookups_use_the_declaring_namespace() {
    for (restriction, expected) in [
        ("(Entry ->)?", "(Data::Entry ->)?"),
        ("(Entry -> Entry)?", "(Data::Entry -> Data::Entry)?"),
        ("(Entry -> Entry?)", "Data::Entry -> Data::Entry?"),
        (
            "(Entry, Array(Entry) -> Bool)?",
            "(Data::Entry, Array(Data::Entry) -> Bool)?",
        ),
        ("(Entry ->) | String", "(Data::Entry ->) | String"),
        ("(::Entry ->)?", "(Entry ->)?"),
    ] {
        hover(
            &format!("module Data\n def take(handler : {restriction})\n  ¦handler\n end\nend"),
            &format!("handler : {expected}"),
        );
    }
}
