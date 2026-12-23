//! Calls can have zero arguments without parentheses. A block attached to
//! the outer expression never belongs to the bare call used as its receiver.
use microlite::Server;
use serde_json::{Value, json};

fn ask(source: &str, method: &str) -> Value {
    let (before, after) = source.split_once('¦').unwrap();
    let uri = "file:///overloads.cr";
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{before}{after}")
        }}}),
    );
    let position = json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()});
    let mut params = json!({"textDocument":{"uri":uri},"position":position});
    if method == "inlayHint" {
        params["range"] = json!({"start":{"line":0,"character":0},"end":position});
    }
    let mut reply = server
        .request(json!({"id":1,"method":format!("textDocument/{method}"),"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{source}\n{reply}");
    reply["result"].take()
}

fn definitions(source: &str) -> Vec<u64> {
    ask(source, "definition")
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["range"]["start"]["line"].as_u64().unwrap())
        .collect()
}

#[test]
fn bare_zero_argument_methods_use_their_own_arity_and_block() {
    let defs = "def read(n : Int32); end\ndef read(&); yield; end\ndef read; end\n";
    for (call, line) in [
        ("re¦ad", 2),
        ("re¦ad()", 2),
        ("re¦ad if ready?", 2),
        ("return re¦ad", 2),
        ("x = re¦ad", 2),
        ("foo(re¦ad)", 2),
        ("re¦ad.tap { work }", 2),
        ("re¦ad.tap do |x|\n x\nend", 2),
        ("re¦ad 1", 0),
        ("re¦ad { 42 }", 1),
        ("re¦ad do\n 42\nend", 1),
        ("re¦ad(&handler)", 1),
    ] {
        let source = format!("{defs}{call}");
        assert_eq!(definitions(&source), [line], "{call}");
    }
    assert_eq!(
        ask(&format!("{defs}re¦ad"), "hover")["contents"]["value"],
        "def read : Nil"
    );
}

#[test]
fn bare_selection_flows_into_receiver_types_but_never_reinterprets_declarations() {
    let defs = "class Box\n def key; end\nend\ndef lookup(k) : Int32; end\ndef lookup : Box; end\n";
    assert_eq!(definitions(&format!("{defs}lookup.ke¦y")), [1]);
    assert_eq!(
        ask(&format!("{defs}x = lookup\n¦x"), "hover")["contents"]["value"],
        "x : Box"
    );
    assert_eq!(
        definitions(&defs.replace("lookup(k)", "loo¦kup(k)")),
        [3, 4]
    );
    for partial in ["loo¦kup(", "loo¦kup {", "loo¦kup do"] {
        assert_eq!(
            definitions(&format!("{defs}{partial}")),
            [3, 4],
            "{partial}"
        );
    }
}

#[test]
fn fixed_parameters_win_before_splat_fallbacks_in_both_declaration_orders() {
    for reversed in [false, true] {
        let mut methods = [
            "def collect(item) : String; end",
            "def collect(*items : Int32) : Int32; end",
        ];
        if reversed {
            methods.reverse();
        }
        let fixed = u64::from(reversed);
        let variadic = 1 - fixed;
        let header = methods.join("\n");
        for (call, line) in [
            ("co¦llect(1)", fixed),
            ("co¦llect 1", fixed),
            ("co¦llect(1, 2)", variadic),
            ("co¦llect", variadic),
        ] {
            assert_eq!(
                definitions(&format!("{header}\n{call}")),
                [line],
                "{header}: {call}"
            );
        }
        assert_eq!(
            ask(&format!("{header}\ncollect(¦1)"), "signatureHelp")["activeSignature"],
            fixed
        );
        let hints = ask(&format!("{header}\ncollect(1)¦"), "inlayHint");
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|hint| hint["kind"] == 2 && hint["label"] == "item:"),
            "{hints}"
        );
        assert_eq!(
            ask(&format!("{header}\nx = collect(1)\n¦x"), "hover")["contents"]["value"],
            "x : String"
        );
    }
}

#[test]
fn omitted_keyword_splats_and_required_fixed_prefixes_break_arity_ties() {
    let defs = "class Stream
  def read(*, limit = 1); end
  def read; end
  def emit(*parts); end
  def emit(head, *rest); end
  def flush(**options); end
  def flush(*, force); end
end\n";
    for (call, line) in [
        ("re¦ad", 2),
        ("re¦ad()", 2),
        ("re¦ad(limit: 2)", 1),
        ("em¦it", 3),
        ("em¦it 1", 4),
        ("em¦it(1,2,3)", 4),
        ("fl¦ush", 5),
        ("fl¦ush(force: true)", 6),
        ("fl¦ush(delay: 3)", 5),
    ] {
        assert_eq!(
            definitions(&format!("{defs}Stream.new.{call}")),
            [line],
            "{call}"
        );
    }
}

#[test]
fn incompatible_unknown_and_union_inputs_preserve_possible_variadic_targets() {
    let defs = "def convert(value : Int32) : String; end\ndef convert(*values) : Bool; end\n";
    assert_eq!(definitions(&format!("{defs}con¦vert(false)")), [1]);
    assert_eq!(definitions(&format!("{defs}con¦vert(unknown)")), [0, 1]);
    assert_eq!(definitions(&format!("{defs}con¦vert(*args)")), [0, 1]);
    let union = format!("{defs}def go(v : Int32 | String)\n x = convert(v)\n ¦x\nend");
    assert_eq!(
        ask(&union, "hover")["contents"]["value"],
        "x : Bool | String"
    );
    let receivers = "class First\n def show; end\nend\nclass Second\n def show(*items); end\nend\n";
    assert_eq!(
        definitions(&format!(
            "{receivers}def go(x : First | Second); x.sh¦ow; end"
        )),
        [1, 4]
    );
}

#[test]
fn an_implementation_hides_its_specialized_abstract_contract_only() {
    let source = r#"module Writer(T)
  abstract def put(index : Int, value : T)
  abstract def put(index : Int, value : Bool)
  abstract def each(& : T ->)
end
struct Storage(N)
  include Writer(String)
  def put(index : Int, value : String); end
  def each(& : String ->); yield "item"; end
  def each; end
end
"#;
    for (call, lines) in [
        ("p¦ut(0, unknown)", vec![7, 2]),
        ("p¦ut(0, true)", vec![2]),
        ("p¦ut(0, \"value\")", vec![7]),
        ("e¦ach { |s| puts s }", vec![8]),
        ("e¦ach", vec![9]),
    ] {
        assert_eq!(
            definitions(&format!("{source}Storage(128).new.{call}")),
            lines,
            "{call}"
        );
    }
    assert_eq!(
        definitions(&format!(
            "{source}def send(w : Writer(String))\n  w.p¦ut(0, \"s\")\nend"
        )),
        // The abstract contract remains first, then its String implementation.
        [1, 7]
    );
}

#[test]
fn aliases_to_generic_instances_keep_arguments_during_dispatch() {
    let defs = r#"struct Table(V)
  def value : V; end
end
module App
  class User
    def key; end
  end
  alias Users = Table(User)
  alias Rows = Users
end
def choose(item : App::User); end
def choose(item : String); end
"#;
    for alias in ["Users", "Rows"] {
        let head = format!("{defs}def demo(rows : App::{alias})\n");
        assert_eq!(definitions(&format!("{head}  rows.value.k¦ey\nend")), [5]);
        assert_eq!(
            definitions(&format!("{head}  ch¦oose(rows.value)\nend")),
            [10]
        );
    }
    assert_eq!(
        definitions(&format!("{defs}def demo(rows : App::Us¦ers)\nend")),
        [7]
    );
}

#[test]
fn literal_symbol_casts_use_real_enum_members_and_the_declaring_scope() {
    let source = r#"module App
  enum Status
    HTTPStatus = 2
    OK
  end
  enum Mode
    OK
    Delayed
  end
  alias Result = Status | Nil
  def self.check(code : Array(Status)) : Nil; end
  def self.check(code : Result) : String; end
  def self.check(code : Mode) : Bool; end
end
"#;
    for (arg, expected) in [
        (":HTTPStatus", vec![11]),
        (":http_status", vec![11]),
        ("code: :\"http_status\"", vec![11]),
        (":delayed", vec![12]),
        (":ok", vec![11, 12]),
        (":absent", vec![10, 11, 12]),
        ("code", vec![10, 11, 12]),
    ] {
        assert_eq!(
            definitions(&format!("{source}code = :delayed\nApp.ch¦eck({arg})")),
            expected,
            "{arg}"
        );
    }
    assert_eq!(
        ask(
            &format!("{source}value = App.check(:delayed)\n¦value"),
            "hover"
        )["contents"]["value"],
        "value : Bool"
    );
    assert_eq!(
        ask(&format!("{source}App.check(:delayed¦)"), "signatureHelp")["activeSignature"],
        2
    );
    for param in ["code", "code : Symbol", "*code : Symbol"] {
        let with_direct = format!("{source}def App.check({param}); end\nApp.ch¦eck(:ok)");
        assert_eq!(definitions(&with_direct), [14]);
    }
}

#[test]
fn wildcard_parameters_accept_union_arms_and_yield_to_more_specific_overloads() {
    let defs = r#"class Writer
  def emit(obj : _) : Int32; 1; end
  def emit(*objects : _) : Bool; false; end
end
def show(value : String | Int32, writer : Writer)
"#;
    for (expr, expected) in [
        ("writer.em¦it(value)", 1),
        ("writer.em¦it(value, value)", 2),
    ] {
        assert_eq!(definitions(&format!("{defs}  {expr}\nend")), [expected]);
    }
    let hover = ask(
        &format!("{defs}  answer = writer.emit(value)\n  ans¦wer\nend"),
        "hover",
    );
    assert_eq!(hover["contents"]["value"], "answer : Int32");

    let specific = defs.replace(
        "  def emit(*objects : _) : Bool; false; end",
        "  def emit(obj : String) : Bool; false; end",
    );
    assert_eq!(
        definitions(&format!("{specific}  writer.em¦it(value)\nend")),
        [1, 2]
    );
    assert_eq!(
        definitions(&format!("{specific}  writer.em¦it(\"ok\")\nend")),
        [2]
    );
    assert_eq!(
        definitions(&format!("{specific}  writer.em¦it(1)\nend")),
        [1]
    );
}

#[test]
fn explicit_wildcards_remain_open_in_the_declaration() {
    let source = r#"class Book
  def title : String; ""; end
end
def preview(item : _)
  item.ti¦tle
end
preview(Book.new)"#;
    // Removing the caller leaves the same open structural constraint.
    for body in [source.to_owned(), source.replace("preview(Book.new)", "")] {
        assert_eq!(definitions(&body), [1]);
        assert_eq!(
            ask(&body.replace("item.ti¦tle", "it¦em.title"), "hover")["contents"]["value"],
            "item : ~Book"
        );
    }
    // Another class with the same method leaves only the caller as evidence.
    let competing = format!("{source}\nclass Article; def title; end; end");
    assert_eq!(definitions(&competing), [1]);
    assert!(definitions(&competing.replace("preview(Book.new)", "")).is_empty());
    assert_eq!(
        ask(
            &source
                .replace("item.ti¦tle", "item.title")
                .replace("preview(Book", "pre¦view(Book"),
            "hover"
        )["contents"]["value"],
        "def preview(item : _) : String"
    );

    let source = r#"def preview(item : _, ok : Bool)
  result = ok ? item : 42
  res¦ult
end"#;
    assert_eq!(ask(source, "hover")["contents"]["value"], "result : ~Int32");
    let hints = ask(source, "inlayHint");
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["label"] == ": ~Int32"),
        "{hints}"
    );
}

#[test]
fn a_variadic_include_yields_the_union_of_its_type_arguments() {
    let lib = r#"module Enumerable(T)
  def any?(& : T ->) : Bool; end
end
module Indexable(T)
  include Enumerable(T)
end
struct Tuple
  include Indexable(Union(*T))
end
class Stack(Head, *Elements)
  include Enumerable(Union(*Elements))
end
class Writer
  def emit(text : String) : Bool; end
  def emit(char : Char) : Int32; end
end
"#;
    let code = |ty: &str, body: &str| {
        format!(
            "{lib}def preview(values : {ty}, writer : Writer)\n  values.any? {{ |item| {body} }}\nend"
        )
    };
    for (ty, expected) in [
        ("{Char, Char} | {Char}", "Char"),
        ("Tuple(Char, String)", "Char | String"),
        ("Stack(Int32, String, Symbol)", "String | Symbol"),
        ("Stack(Int32, String, _)", "~String"),
        (
            "{String, Array(Int32 | String)}",
            "Array(Int32 | String) | String",
        ),
    ] {
        let hover = ask(&code(ty, "it¦em"), "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("item : {expected}"),
            "{ty}: {hover}"
        );
    }
    let literal = format!(
        "{lib}def run(flag : Bool, writer : Writer)\n  items = flag ? {{'a', 'b'}} : {{'c'}}\n  items.any? {{ |item| writer.em¦it(item) }}\nend"
    );
    assert_eq!(definitions(&literal), [14]);
}

#[test]
fn a_typed_union_member_cannot_choose_a_parameter_label_for_another_receiver() {
    let source = r#"class First
  def write(value); end
end
class Second
  def write(text : String); end
  def write(num : Int32); end
end
def emit(outlet : First | Second)
  outlet.write("test")¦
end"#;
    let hints = ask(source, "inlayHint");
    assert!(!hints.to_string().contains("text:"), "{hints}");
    let hints = ask(&source.replace("write(value)", "write(text)"), "inlayHint");
    assert!(hints.to_string().contains("text:"), "{hints}");
}

#[test]
fn one_overload_explains_navigation_result_signature_and_diagnostics() {
    let lib =
        "def read(key : String) : Bool; true; end\ndef read(key : Int32) : Symbol; :ok; end\n";
    for (literal, line, ty) in [("42", 1, "Symbol"), ("\"x\"", 0, "Bool")] {
        let source = |expr: &str| format!("{lib}result = {expr}\nresult");
        assert_eq!(definitions(&source(&format!("re¦ad({literal})"))), [line]);
        let hover = ask(&format!("{lib}result = read({literal})\nres¦ult"), "hover");
        assert_eq!(hover["contents"]["value"], format!("result : {ty}"));
        let call = source(&format!("read({literal}¦)"));
        let help = ask(&call, "signatureHelp");
        let active = help["activeSignature"].as_u64().unwrap() as usize;
        assert!(
            help["signatures"][active]["label"]
                .as_str()
                .unwrap()
                .contains(ty),
            "{help}"
        );
        let report = ask(&call, "diagnostic");
        assert_eq!(report["items"], json!([]), "{report}");
    }
}

#[test]
fn abstract_return_keeps_the_body_selected_by_the_local_factory() {
    let source = "module Reader
  abstract def read
end
class Other
  include Reader
  def read; 1; end
end
class File
  include Reader
  def read; 2; end
end
def open : Reader
  File.new
end
def run
  reader = open
  reader.re¦ad
end";
    assert_eq!(definitions(source), [1, 9]);
    assert_eq!(ask(source, "implementation").as_array().unwrap().len(), 2);
    for expr in [
        "flag ? File.new : Other.new",
        "return Other.new if flag; File.new",
        "open",
    ] {
        assert_eq!(definitions(&source.replace("File.new", expr)), [1, 5, 9]);
    }
    let custom = source.replace("class File", "class File; def self.new; Other.new; end");
    assert_eq!(definitions(&custom), [1, 5, 9]);
    let reassigned = source.replace("reader = open", "reader = open\n  reader = other if flag");
    assert_eq!(
        definitions(&format!("{reassigned}\ndef other : Reader; Other.new; end")),
        [1, 5, 9]
    );
}
