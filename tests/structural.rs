//! These tests have no entrypoint or concrete calls into the method under test.
use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = "file:///app/protocol.cr";
const MAIN: &str = "file:///app/main.cr";
const WRITERS: &str = r#"module Docs
  class Base
    def group(&); yield; end
  end
  class Encoder < Base
    # Write a number
    def put(key : String, value : Int32) : Bool; end
  end
  class Reader
    def put(key : String, value : Int32) : String; end
  end
  class Group
    def group(&); yield; end
  end
end
class Docs::Encoder
  getter ready : Bool
end
class Array(T)
  def each(& : T ->); end
end"#;

fn setup(lib: &str, marked: &str) -> (Server, Value) {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}));
    s.index_source(LIB, Some(lib), None);
    let (l, r) = marked.split_once('¦').unwrap();
    let pos = json!({"line":1+l.matches('\n').count(), "character":l.rsplit('\n').next().unwrap().encode_utf16().count()});
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":MAIN,"version":1,"text":format!("require \"./protocol\"\n{l}{r}")
        }}}),
    );
    (s, pos)
}

fn request(s: &mut Server, method: &str, pos: &Value) -> Value {
    s.request(
        json!({"id":1,"method":format!("textDocument/{method}"),"params":{
            "textDocument":{"uri":MAIN}, "position":pos, "newName":"updated",
            "context":{"includeDeclaration":true},
            "range":{"start":{"line":0,"character":0},"end":pos}
        }}),
    )
    .unwrap()
}

fn query(lib: &str, source: &str, method: &str) -> Value {
    let (mut s, pos) = setup(lib, source);
    let reply = request(&mut s, method, &pos);
    assert!(reply.get("error").is_none(), "{source}: {reply}");
    reply["result"].clone()
}

fn inferred(lib: &str, body: &str, expected: Option<&str>) {
    let src = format!("def render(wri¦ter)\n  {body}\nend");
    let hover = query(lib, &src, "hover");
    assert_eq!(
        hover["contents"]["value"],
        format!("writer : {}", expected.unwrap_or("_")),
        "{body}: {hover}"
    );
}

#[test]
fn inherited_and_reopened_members_constrain_a_captured_receiver_without_callers() {
    let body = "writer.group do\n    writer.put(\"key\", 1)\n  end";
    for calls in [
        "",
        "\nrender(Docs::Reader.new)",
        "\nrender(unknown)\nrender(false)",
    ] {
        let src = format!("def render(writer)\n  {body}\nend{calls}");
        let jump = query(
            WRITERS,
            &src.replace("writer.put", "writer.p¦ut"),
            "definition",
        );
        assert_eq!(jump.as_array().unwrap().len(), 1, "{jump}");
        assert_eq!(jump[0]["uri"], LIB);
        assert_eq!(jump[0]["range"]["start"]["line"], 6);
        let hover = query(WRITERS, &src.replace("writer.put", "wri¦ter.put"), "hover");
        assert_eq!(hover["contents"]["value"], "writer : ~Docs::Encoder");
        let hints = query(WRITERS, &format!("{src}¦"), "inlayHint");
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["label"] == ": ~Docs::Encoder"),
            "{hints}"
        );
    }
    inferred(WRITERS, "writer.put(\"key\", 1)", None);
    inferred(
        WRITERS,
        "writer.group { }; writer.ready",
        Some("~Docs::Encoder"),
    );
    let result = query(
        WRITERS,
        "def render(writer)\n writer.group { }\n ok = writer.put(\"a\", 2)\n o¦k\nend",
        "hover",
    );
    assert_eq!(result["contents"]["value"], "ok : ~Bool");
}

#[test]
fn complete_operations_drive_completion_through_a_partial_edit() {
    for edit in ["writer.¦", "writer.rea¦"] {
        let source =
            format!("def show(writer)\n writer.group {{ }}\n writer.put(\"a\", 1)\n {edit}\nend");
        let list = query(WRITERS, &source, "completion");
        assert!(
            list.as_array()
                .unwrap()
                .iter()
                .any(|c| c["label"] == "ready"),
            "{list}"
        );
    }
}

#[test]
fn only_matching_public_instance_shapes_are_evidence() {
    let lib = r#"class Ticket
  def check(key : Int32, *, mode value = false); end
  def build(&); end
  def [](i : Int); end
  def []?(i : Int); end
  def []=(i : Int, val : String); end
  def flag=(value : Bool); end
end
class Other
  def check(key : String); end
  def build; end
  def [](start, count); end
  def self.flag=(value); end
  private def secret; end
  protected def hidden; end
  macro expand; end
end
def plain; end"#;
    for body in [
        "writer.check(1)",
        "writer.check(1, mode: true)",
        "writer.build { 1 }",
        "v = writer[0]",
        "writer[0]?",
        "writer[1] = \"s\"",
        "writer.flag = false",
    ] {
        inferred(lib, body, Some("~Ticket"));
    }
    for body in ["writer.build", "writer[1, 2]", "writer.check(\"x\")"] {
        inferred(lib, body, Some("~Other"));
    }
    for body in [
        "writer.secret",
        "writer.hidden",
        "writer.expand",
        "writer.plain",
        "writer.check",
        "writer.check(1, other: true)",
        "writer.check(false)",
        "writer.check(*args)",
        "writer.check(1); writer.build",
        "writer[true]?",
        "writer.flag = 1",
    ] {
        inferred(lib, body, None);
    }
}

#[test]
fn binding_identity_and_control_flow_bound_the_requirements() {
    let lib = "class Lamp\n def blink; end\nend\nclass Motor\n def spin; end\nend";
    for body in [
        "writer = other; writer.blink",
        "writer = other if enabled; writer.blink",
        "items.each { |writer| writer.blink }",
        "if writer.is_a?(Lamp); writer.blink; end",
        "return unless writer.responds_to?(:spin)\n  writer.spin",
        "if flag; writer.blink; else; writer.spin; end",
        "# writer.blink\n  \"writer.spin\"",
        "other_out.blink",
        "writer.blink; writer.spin",
    ] {
        inferred(lib, body, None);
    }
    for body in [
        "if writer.blink; true; end",
        "writer.blink; writer = other; writer.spin",
        "writer.blink; items.each { |writer| writer.spin }",
        "items.each { |item| writer.blink }",
        "return writer.blink",
    ] {
        inferred(lib, body, Some("~Lamp"));
    }
    let hover = query(lib, "def show(writer : Motor); wri¦ter.blink; end", "hover");
    assert_eq!(hover["contents"]["value"], "writer : Motor");
}

#[test]
fn dependency_edits_invalidate_both_positive_and_negative_matches() {
    let (mut s, pos) = setup(
        WRITERS,
        "def build(writer)\n writer.group { }\n writer.p¦ut(\"a\", 1)\nend",
    );
    let targets = |s: &mut Server| {
        request(s, "definition", &pos)["result"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(targets(&mut s), 1);
    let extra = format!("{WRITERS}\nclass Docs::Reader\n def group(&); end\nend");
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":LIB,"version":1,"text":extra}}}));
    assert_eq!(targets(&mut s), 0);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":LIB}}}));
    assert_eq!(targets(&mut s), 1);
}

#[test]
fn structural_navigation_does_not_authorize_a_rename() {
    let (mut s, pos) = setup(
        WRITERS,
        "def build(writer)\n writer.group { }\n writer.p¦ut(\"a\", 1)\nend",
    );
    assert_eq!(request(&mut s, "definition", &pos)["result"][0]["uri"], LIB);
    for method in ["prepareRename", "rename"] {
        let reply = request(&mut s, method, &pos);
        assert!(reply.get("result").is_none_or(Value::is_null), "{reply}");
    }
    let (mut s, pos) = setup(
        "",
        "class Writer\n def p¦ut; end\nend\ndef build(writer); writer.put; end",
    );
    let reply = request(&mut s, "rename", &pos);
    assert!(reply.get("result").is_none(), "{reply}");
}

#[test]
fn local_writes_and_unknown_yields_have_separate_slots() {
    for (src, expected) in [
        (
            "def f; output = source; output.ready; out¦put.group { }; end",
            "output : ~Docs::Encoder",
        ),
        (
            "def f; output = source; output.ready; output = another; out¦put.put(\"a\", 1); end",
            "output : _",
        ),
        (
            "def f; output = Docs::Reader.new; out¦put.ready; end",
            "output : Docs::Reader",
        ),
        (
            "def f; source.each { |output| output.group { }; out¦put.put(\"a\", 1) }; end",
            "output : ~Docs::Encoder",
        ),
        (
            "def f; [Docs::Reader.new].each { |output| output.ready; out¦put.group { } }; end",
            "output : Docs::Reader",
        ),
        (
            "def f; output = source; items.each { |output| output.ready }; out¦put.put(\"a\", 1); end",
            "output : _",
        ),
    ] {
        let hover = query(WRITERS, src, "hover");
        assert_eq!(hover["contents"]["value"], expected, "{src}: {hover}");
    }
}

#[test]
fn a_chained_operation_can_distinguish_two_compatible_readers() {
    let lib = r#"class Packet
  def decode(bits : Int32) : String; end
end
class Frame
  def decode(bits : Bool) : String; end
end
class Decoder
  getter payload : Packet
end
class Display
  getter payload : Frame
end"#;
    inferred(lib, "writer.payload", None);
    inferred(lib, "writer.payload.decode(32)", Some("~Decoder"));
    inferred(lib, "writer.payload.decode(false)", Some("~Display"));
    inferred(lib, "writer.payload.decode(unknown)", None);
    inferred(lib, "writer.payload.dec", None);
    inferred(
        lib,
        "writer.payload.decode(32); writer.payload.decode(false)",
        None,
    );
    let jump = query(lib, "def f(w); w.pa¦yload.decode(32); end", "definition");
    assert_eq!(jump[0]["range"]["start"]["line"], 7, "{jump}");
}

#[test]
fn chained_constraints_follow_reaching_writes_parentheses_and_copies() {
    let lib = r#"class Letter
  def envelope : Paper; end
end
class Packet
  def envelope : Frame; end
end
class Paper
  def open(key : Int32) : Page; end
end
class Frame
  def open(key : Int32) : Record; end
end
class Page
  def lines : Int32; end
end
class Record
  def fields : Int32; end
end"#;
    for body in [
        "(writer.envelope.open(2)).lines",
        "env = writer.envelope; (env.open(2)).lines",
        "env = writer.envelope; copy = env; result = copy.open(2); result.lines",
        "env = writer.envelope; (env.open(2)).lines.incompl",
    ] {
        inferred(lib, body, Some("~Letter"));
    }
    for body in [
        "env = writer.envelope; env = other; env.open(2).lines",
        "env = writer.envelope; each { |env| env.open(2).fields }",
        "env = writer.envelope; env.open(2).lines; env.open(3).fields",
        "a = writer.envelope; b = writer.envelope; a.open(2).lines; b.open(2).fields",
        "writer.envelope.open(2).fields; writer.envelope.open(2).lines",
        "env = writer.envelope; env.open(2).missing",
    ] {
        inferred(lib, body, None);
    }
    let src = "def run(x); env = x.envelope; page = (env.open(2)); page.fi¦elds; end";
    assert_eq!(
        query(lib, src, "definition")[0]["range"]["start"]["line"],
        16
    );
}

#[test]
fn shared_result_projections_do_not_pick_an_arbitrary_provider() {
    let lib = r#"class Packet
  def send; end
end
class HTTP
  getter payload : Packet
end
class File
  def payload : Packet; end
end"#;
    inferred(lib, "writer.payload.send", None);
    let jump = query(lib, "def f(w); w.pa¦yload.send; end", "definition");
    assert_eq!(jump, json!([]));
    let jump = query(lib, "def f(w); w.payload.se¦nd; end", "definition");
    assert_eq!(jump[0]["range"]["start"]["line"], 1, "{jump}");
    let src = "def f(w); p = w.payload; ¦p; end";
    let hover = query(lib, src, "hover");
    assert_eq!(hover["contents"]["value"], "p : ~Packet");
    let conflicting = lib.replace("payload : Packet;", "payload : String;");
    assert_eq!(
        query(&conflicting, src, "hover")["contents"]["value"],
        "p : _"
    );
    let missing = lib.replace("payload : Packet;", "payload;");
    assert_eq!(query(&missing, src, "hover")["contents"]["value"], "p : _");
    for src in [
        "def f; unknown.payload.se¦nd; end",
        "def f(w : String); w.payload.se¦nd; end",
        "def f(w); w.payload(1).se¦nd; end",
    ] {
        assert_eq!(query(lib, src, "definition"), json!([]), "{src}");
    }
}

#[test]
fn aliases_share_requirements_only_while_the_copied_value_reaches_a_read() {
    inferred(
        WRITERS,
        r#"x = writer; y = x; writer.group { }; y.put("a", 1)"#,
        Some("~Docs::Encoder"),
    );
    inferred(
        WRITERS,
        r#"x = writer; writer = other; x.ready"#,
        Some("~Docs::Encoder"),
    );
    for body in [
        r#"x = writer; x = other; x.ready"#,
        r#"x = writer; x = other if flag; x.ready"#,
        r#"x = writer; items.each { |x| x.ready }"#,
        r#"x = writer, other; x.ready"#,
        r#"x = writer if flag; x.ready"#,
        r#"if writer.is_a?(Docs::Encoder); x = writer; x.ready; end"#,
    ] {
        inferred(WRITERS, body, None);
    }
}

#[test]
fn overload_constraints_respect_independent_argument_types_and_repeated_writes() {
    let lib = r#"class Text
  def write(x : String); end
  def label=(text : String); end
  def []=(i : Int32, text : String); end
  def pair(x : T, y : T) forall T; end
end
class Number
  def write(x : Int32); end
  def label=(n : Int32); end
  def []=(i : Int32, n : Int32); end
  def pair(x : String, y : Int32); end
end"#;
    let src = "def f(writer, value : String); wri¦ter.write(value); end";
    assert_eq!(
        query(lib, src, "hover")["contents"]["value"],
        "writer : ~Text"
    );
    inferred(lib, "writer.label = 1; writer.label = \"s\"", None);
    inferred(lib, "writer[0] = 1; writer[0] = \"s\"", None);
    inferred(lib, "writer.pair(\"s\", 2)", Some("~Number"));
    inferred(lib, "writer.pair(1, 2)", Some("~Text"));
    inferred(lib, "writer.write(unknown)", None);
    inferred(lib, "writer.write(writer)", None);
    inferred(lib, &"writer.write(1); ".repeat(64), Some("~Number"));
}

#[test]
fn multiple_implementations_can_share_one_method_origin() {
    let lib = r#"module Printable
  def print; end
end
class File
  include Printable
  def close; end
end
class Socket
  include Printable
  def close; end
end"#;
    inferred(lib, "writer.print; writer.close", Some("~Printable"));
    let jump = query(lib, "def f(w); w.pr¦int; w.close; end", "definition");
    assert_eq!(jump[0]["range"]["start"]["line"], 1, "{jump}");
    assert_eq!(
        query(lib, "def f(w); w.print; w.cl¦ose; end", "definition"),
        json!([])
    );
}

#[test]
fn overrides_are_distinct_providers_even_with_a_common_parent() {
    let lib = r#"class Base
  def read; end
end
class Child < Base
  def read; end
  def close; end
end"#;
    inferred(lib, "writer.read", None);
    inferred(lib, "writer.read; writer.close", Some("~Child"));
}

#[test]
fn distinct_operations_recover_an_untyped_yield_but_never_replace_a_typed_input() {
    let lib = format!(
        "{WRITERS}\nclass Source\n def self.stream(&); yield missing; end\n def self.typed(& : Docs::Reader ->); end\nend"
    );
    let src = "Source.stream { |writer| writer.group { }; wri¦ter.put(\"a\", 1) }";
    let hover = query(&lib, src, "hover");
    assert_eq!(hover["contents"]["value"], "writer : ~Docs::Encoder");
    let typed = query(&lib, &src.replace("stream", "typed"), "hover");
    assert_eq!(typed["contents"]["value"], "writer : Docs::Reader");
}

#[test]
fn projections_keep_generic_alternatives_and_ignore_nonreturning_paths() {
    let lib = r#"class Buffer(T)
  def flush; end
end
class One
  getter output : Buffer(Int32)
end
class Two
  getter output : Buffer(String)
end
class Abstract
  def output : NoReturn; raise "unimplemented"; end
end"#;
    let source = "def f(x); outbox = x.output; out¦box; end";
    let hover = query(lib, source, "hover");
    assert_eq!(
        hover["contents"]["value"],
        "outbox : ~(Buffer(Int32) | Buffer(String))"
    );
    let src = "def f(x); x.output.fl¦ush; end";
    let jump = query(lib, src, "definition");
    assert_eq!(jump.as_array().unwrap().len(), 1, "{jump}");
    assert_eq!(jump[0]["range"]["start"]["line"], 1);
    inferred(lib, "writer.output.flush", None);

    let optional = lib.replace("Buffer(String)", "Buffer(String)?");
    let hover = query(&optional, source, "hover");
    assert_eq!(
        hover["contents"]["value"],
        "outbox : ~(Buffer(Int32) | Buffer(String) | Nil)"
    );
    for other in ["String", "Buffer(String).class"] {
        let changed = lib.replace("Buffer(String)", other);
        assert_eq!(
            query(&changed, source, "hover")["contents"]["value"],
            "outbox : _",
            "{other}"
        );
    }
}

#[test]
fn each_viable_overload_can_witness_the_next_operation_in_a_chain() {
    let lib = r#"class Rune
  def ascii?; end
end
class Text
  def [](idx : Int32) : Rune; end
  def [](idx : String) : Text; end
end
class Chunk(T)
  def [](idx : Int32) : Chunk(T); end
  def copy_to(ptr); end
end"#;
    inferred(lib, "writer[idx].ascii?", Some("~Text"));
    inferred(lib, "writer[idx].copy_to(dest)", Some("~Chunk(_)"));
    inferred(lib, "writer[idx].ascii?; writer[other].copy_to(dest)", None);
    inferred(lib, "writer[idx].unknown", None);
    let other = format!("{lib}\nclass Other; def [](i) : Rune; end; end");
    inferred(&other, "writer[idx].ascii?", None);
    let src = "def f(w); w[idx].co¦py_to(dest); end";
    let jump = query(lib, src, "definition");
    assert_eq!(jump[0]["range"]["start"]["line"], 9, "{jump}");
}

#[test]
fn unrelated_reads_and_named_labels_do_not_exhaust_receiver_evidence() {
    let lib = "class Reader; def stream; end; end\ndef trace(item); end";
    for line in ["trace(item: item)", "if item; true; end", "other(item: 1)"] {
        let noise = format!("  {line}\n").repeat(145);
        let source = format!("def render(item)\n  item.st¦ream\n{noise}end");
        let result = query(lib, &source, "definition");
        assert_eq!(result[0]["uri"], LIB, "{line} {result}");
    }
    let source = "def save(item : String); end\ndef render(it¦em); save(item: other); end";
    assert_eq!(query("", source, "hover")["contents"]["value"], "item : _");
}

#[test]
fn operations_constrain_an_open_element_without_choosing_the_container() {
    let lib = r#"class Span
  def start; end
  def width; end
end
class Label
  def width; end
end
class Pages(T)
  def [](pos : Int32) : T; end
  getter current : T
end
class Rows(T)
  def [](pos : Int32) : T; end
  getter current : T
end"#;
    for (left, right) in [("[1]", "[0]"), (".current", ".current")] {
        let body = format!("items{left}.start; items{right}.wi¦dth");
        let source = format!("def work(items); {body}; end");
        let jump = query(lib, &source, "definition");
        assert_eq!(jump.as_array().unwrap().len(), 1, "{body}: {jump}");
        assert_eq!(jump[0]["range"]["start"]["line"], 2);
        let recv = source
            .replace("wi¦dth", "width")
            .replace("work(items)", "work(ite¦ms)");
        assert_eq!(
            query(lib, &recv, "hover")["contents"]["value"],
            "items : _",
            "{recv}"
        );
        let conflict = format!("{lib}\nclass Label; def start; end; end");
        assert_eq!(query(&conflict, &source, "definition"), json!([]));
    }
    for body in [
        "items[1].width; items[0].wi¦dth",
        "items[1].start; items.current.wi¦dth",
        "items[1].start; other[0].wi¦dth",
        "items[1].start; items = other; items[0].wi¦dth",
        "items[1].start; items[false].wi¦dth",
    ] {
        let src = format!("def work(items, other); {body}; end");
        assert_eq!(query(lib, &src, "definition"), json!([]), "{body}");
    }
    let closed = lib
        .replace(" : T\n", " : Label\n")
        .replace(" : T;", " : Label;");
    let src = "def work(items); items[1].start; items[0].wi¦dth; end";
    let jump = query(&closed, src, "definition");
    assert_eq!(jump[0]["range"]["start"]["line"], 5, "{jump}");
}

#[test]
fn callers_choose_between_implementations_of_the_same_protocol() {
    let lib = r#"class Item
  def title; end
  def advance; end
end
class Page(T)
  def front : T; end
  def visit(& : T ->); end
  def current : T; end
  def length; end
end
class Stack(T)
  def front : T; end
  def visit(& : T ->); end
  def current : T; end
  def length; end
end
class Span
  def start; end
  def width; end
end
class Match
  def start(group = 0); end
  def width; end
end
class Bag(T)
  def [](i : Int32) : T; end
end
class Pool(T)
  def [](i : Int32) : T; end
end"#;
    for (body, left, right) in [
        ("x.fr¦ont.title", "Page(Item)", "Stack(Item)"),
        (
            "x.vi¦sit { |entry| entry.title }",
            "Page(Item)",
            "Stack(Item)",
        ),
        (
            "x.cu¦rrent.title; x.current.advance",
            "Page(Item)",
            "Stack(Item)",
        ),
        ("x.len¦gth + x.length", "Page(Item)", "Stack(Item)"),
        ("x[0].start; x[1].wi¦dth", "Bag(Span)", "Pool(Match)"),
    ] {
        for call in [
            String::new(),
            format!("f({left}.new)"),
            format!("f({right}.new)"),
        ] {
            let source = format!("def f(x); {body}; end\n{call}");
            let found = query(lib, &source, "definition");
            assert_eq!(
                found.as_array().unwrap().len(),
                usize::from(!call.is_empty()),
                "{source}"
            );
        }
    }
}

#[test]
fn an_unknown_owner_argument_accepts_partial_values_without_erasing_real_restrictions() {
    let lib = r#"class Bag(T)
  def put(value : T); end
  def remove(value); end
end
class Message
  def send; end
end"#;
    let source = "def f(bag, entry); bag.p¦ut(entry); entry.send; bag.remove(entry); end";
    let jump = query(lib, source, "definition");
    assert_eq!(jump[0]["range"]["start"]["line"], 1, "{jump}");

    let lib = format!("{lib}\nclass Bag(T); def put(value : Message); end; end");
    let jump = query(&lib, source, "definition");
    assert_eq!(jump.as_array().unwrap().len(), 1, "{jump}");
    assert_eq!(jump[0]["range"]["start"]["line"], 7, "{jump}");
}

#[test]
fn inherited_operation_can_be_unique_even_when_another_method_has_overrides() {
    let lib = r#"class Base
  def header; end
  def send; end
end
class Child < Base
  def send; end
end
class Other
  def header; end
end"#;
    inferred(lib, "writer.header; writer.send", None);
    let source = "def f(input); input.hea¦der; input.send; end";
    let target = query(lib, source, "definition");
    assert_eq!(target[0]["range"]["start"]["line"], 1, "{target}");
    // The same inherited overload set is safe too. Normal overload
    // ordering picks the exact arity over an optional keyword.
    let overloaded = format!("{lib}\nclass Base; def header(*, raw = false); end; end");
    assert_eq!(query(&overloaded, source, "definition"), target);
    let overridden = format!("{lib}\nclass Child; def header; end; end");
    assert_eq!(query(&overridden, source, "definition"), json!([]));
    let source = "def f(input); input.header; input.se¦nd; end";
    assert_eq!(query(lib, source, "definition"), json!([]));
}

#[test]
fn a_reader_with_an_unresolved_overload_still_has_a_known_path_through_its_result() {
    let lib = r#"class Record
  def label; end
end
class First
  def item : Record; end
end
class Second
  def item : Record; end
  def item(extra = false); unknown; end
end"#;
    let jump = query(lib, "def f(it); it.item.la¦bel; end", "definition");
    assert_eq!(jump[0]["range"]["start"]["line"], 1, "{jump}");
    let jump = query(lib, "def f(it); it.it¦em.label; end", "definition");
    assert_eq!(jump, json!([]));
}

#[test]
fn an_excluded_parent_cannot_hide_the_shared_result_of_its_overrides() {
    let lib = r#"class Base
  def items : NoReturn; raise "unsupported"; end
  def ready? : Bool; end
end
class Left < Base
  def items : Store(String); end
end
class Right < Base
  def items : Store(String); end
end
class Store(T)
  def empty? : Bool; end
  def values : Array(T); end
end
class Other
  def empty? : Bool; end
  def values : Array(Int32); end
end"#;
    for (body, line) in [
        (
            "def read(x); x.ready?; v = x.items; v.em¦pty?; v = v.values; end",
            11,
        ),
        (
            "def read(x); x.ready?; v = x.items; v.empty?; v = v.val¦ues; end",
            12,
        ),
    ] {
        let target = query(lib, body, "definition");
        assert_eq!(target.as_array().unwrap().len(), 1, "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], line, "{target}");
    }
}

#[test]
fn a_self_result_can_preserve_the_shared_receiver_bound_across_overrides() {
    let lib = r#"class Source
  def ready? : Bool; end
  def copy : self; end
end
class Local < Source
  def copy : Local; end
  def render : String; end
end
class Remote < Source
  def copy : Remote; end
  def render : String; end
end"#;
    inferred(
        lib,
        "writer.ready?; copy = writer.copy; copy.render",
        Some("~Source"),
    );
    let different = lib.replace("copy : self", "copy : String");
    inferred(
        &different,
        "writer.ready?; copy = writer.copy; copy.render",
        None,
    );
}

#[test]
fn trailing_condition_dot_does_not_consume_receiver_evidence_from_the_body() {
    let lib = "class Sequence\n  def slice(n : Int32); end\n  def head?; end\n  def length; end\nend\nclass Other\n  def seq; end\nend";
    for keyword in ["if", "unless", "while", "until"] {
        for prefix in ["", "true && "] {
            for newline in ["\n", "\r\n"] {
                let src = format!(
                    "def f(seq)\n  {keyword} {prefix}seq.¦\n    seq.slice(seq.length)\n  end\nend"
                )
                .replace('\n', newline);
                let (mut s, pos) = setup(lib, &src);
                let result = request(&mut s, "completion", &pos);
                let items = result["result"].as_array().unwrap();
                assert!(
                    items.iter().any(|i| i["label"] == "head?"),
                    "{src}: {result}"
                );
                assert!(!items.iter().any(|i| i["label"] == "seq"));
                let hover = query(lib, &src.replace("seq.¦", "se¦q."), "hover");
                assert_eq!(hover["contents"]["value"], "seq : ~Sequence", "{src}");
            }
        }
    }
}

#[test]
fn multiline_conditions_keep_their_only_evidence_and_navigation() {
    let lib = "class Flag\n  def enabled?; end\n  def activate; end\nend";
    let src = "def f(flag)\n  if flag.¦\n    enabled?\n    true\n  end\nend";
    let (mut s, pos) = setup(lib, src);
    let items = request(&mut s, "completion", &pos);
    assert!(
        items["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "activate"),
        "{items}"
    );
    let nav = request(&mut s, "definition", &json!({"line":3,"character":5}));
    assert_eq!(nav["result"][0]["uri"], LIB, "{nav}");
    assert_eq!(nav["result"][0]["range"]["start"]["line"], 1);
}

#[test]
fn a_reassignment_in_a_condition_body_is_not_a_setter_on_the_open_parameter() {
    let lib = "class Sequence\n  def cut; end\n  def head?; end\nend\nclass Other\n  def seq=(v); end\nend";
    let src = "def f(seq)\n  if seq.¦\n    seq = seq.cut\n  end\nend";
    let items = query(lib, src, "completion");
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "head?"),
        "{items}"
    );
}

#[test]
fn an_unbound_result_slot_cannot_rule_out_a_generic_receiver() {
    let lib = r#"class Record
  def key : String; end
end
class Other
  def key : Int32; end
end
class Concrete
  def [](name : String) : Record; end
  def []?(name : String) : Record?; end
  def current : Record; end
  def save; end
end
class Collection(T)
  def [](name : String) : T; end
  def []?(name : String) : T?; end
  def current : T; end
end
class Object
  def tap(&); yield self; end
end
class Nil
  def tap(&); nil; end
end"#;
    for body in [
        r#"writer["a"].ke¦y"#,
        r#"writer.current.ke¦y"#,
        r#"writer["a"]?.tap(&.ke¦y)"#,
        r#"writer["a"].key; value = writer["a"]?; value.tap(&.ke¦y)"#,
    ] {
        inferred(lib, &body.replace('¦', ""), None);
        let source = format!("def read(writer); {body}; end");
        assert_eq!(query(lib, &source, "definition"), json!([]), "{body}");
    }
    // Independent evidence can still identify the concrete reader.
    inferred(lib, r#"writer.save; writer["a"].key"#, Some("~Concrete"));
    let typed = r#"def read(writer : Collection(Other)); writer["a"].ke¦y; end"#;
    assert_eq!(
        query(lib, typed, "definition")[0]["range"]["start"]["line"],
        4
    );
}

#[test]
fn a_nested_block_with_no_source_at_the_projection_cannot_exclude_other_readers() {
    let lib = r#"class Record
  def save; end
end
class Reader
  def choose(key, &)
    available ? Record.new : yield key
  end
  def payload
    choose(1) { fallback }
  end
end
class Other
  def payload; missing; end
end"#;
    inferred(lib, "writer.payload.save", None);
    let src = "def run(input : Reader); item = input.payload; i¦tem; end";
    assert_eq!(
        query(lib, src, "hover")["contents"]["value"],
        "item : ~Record"
    );
}

#[test]
fn untyped_parameter_uses_independent_receiver_evidence_across_statements() {
    let lib = r#"
class Payload
end
class Left
  def first?; end
  def consume(value : Payload); end
end
class Right
  def second?; end
  def consume(value : Payload); end
end
class Other
  def consume(value : String); end
end"#;
    let src = r#"def render(wri¦ter)
  left = source_one
  if left.first?
    left.consume(writer)
  end
  right = source_two
  if right.second?
    right.consume(writer)
  end
end"#;
    for calls in ["", "\nrender(true)", "\nrender(unknown)\nrender(1)"] {
        let hover = query(lib, &format!("{src}{calls}"), "hover");
        assert_eq!(hover["contents"]["value"], "writer : ~Payload");
    }
    let nilable = src.replace("wri¦ter)", "wri¦ter = nil)");
    assert_eq!(
        query(lib, &nilable, "hover")["contents"]["value"],
        "writer : ~Payload?"
    );
    let conflicting = lib.replacen("value : Payload", "value : String", 1);
    assert_eq!(
        query(&conflicting, src, "hover")["contents"]["value"],
        "writer : _"
    );
}
