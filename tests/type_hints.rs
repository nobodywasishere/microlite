use serde_json::{Value, json};
use uvite::Server;

fn point(prefix: &str) -> Value {
    json!({"line":prefix.matches('\n').count(),
        "character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()})
}

// «Type» marks a display-only annotation immediately after the binding.
// [ and ] in source are real Crystal characters. ¦ delimit the visible range.
fn check(marked: &str) {
    let mut text = String::new();
    let mut expected = vec![];
    let mut range = vec![];
    let mut rest = marked;
    while let Some(at) = rest.find(['«', '¦']) {
        text.push_str(&rest[..at]);
        if let Some(tail) = rest[at..].strip_prefix('¦') {
            range.push(point(&text));
            rest = tail;
        } else {
            let (ty, tail) = rest[at..]
                .strip_prefix('«')
                .unwrap()
                .split_once('»')
                .unwrap();
            expected.push(json!({"position":point(&text), "kind":1, "label": format!(": {ty}"), "paddingLeft":true}));
            rest = tail;
        }
    }
    text.push_str(rest);
    let uri = "file:///app/main.cr";
    let mut server = Server::default();
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":text
        }}}),
    );
    if range.is_empty() {
        range = vec![point(""), point(&text)];
    }
    let result = server
        .request(json!({"method":"textDocument/inlayHint", "id":1,
      "params":{"textDocument":{"uri":uri},"range":{"start":range[0],"end":range[1]}}}))
        .unwrap();
    let mut hints = result["result"].as_array().unwrap().clone();
    hints.retain(|item| item["kind"] == 1);
    assert_eq!(hints, expected, "{marked}");
}

#[test]
fn hints_declare_bindings_once_and_preserve_explicit_annotations() {
    check(
        r#"def run(n : Int32, flag«Bool» = true)«Int32»
  name : String
  name = "ok"
  before«Int32» = n
  before = 5
  n = 6
  flag = false
  x«Int32» = before + 1
  x
end
"#,
    );
    check(
        r#"def show(thing«?») : Nil
  _ = thing
  a«?» = thing
  other«?» = unknown
  if person«?» = fetch
    puts person
  end
  list.each { |item«?»| puts item }
end
"#,
    );
}

#[test]
fn class_constants_fields_properties_and_rescues() {
    check(
        r#"class Example
  LIMIT«Int64» = 42_i64
  @@count«Int32» = 1
  @ok«Bool» = true
  @name : String
  getter name«String»
  getter complete«Bool» = false
  property active : Bool
  def initialize(@name«String», note«String» = "hi")«String»
    @name = note
  end
  def read : Nil
    @data«String» = "abc"
  rescue ex«Exception»
    puts ex
  rescue other : IOError
    puts other
  end
end
"#,
    );
}

#[test]
fn parallel_destructured_and_composite_types() {
    check(
        r#"x«Int32», y«Bool» = 1, false
a«String», b«Symbol» = {"hello", :ok}
coords«{Int32, Bool}» = {x, y}
options«{size: Int32, ready: Bool}» = {size: x, ready: y}
items«Array(String)» = [a, "there"]
table«Hash(Int32, String)» = {1 => "one", 2 => "two"}
strings«Array(String)» = [] of String
flags«Hash(String, Bool)» = {} of String => Bool
ambiguous«?» = [1, "two"]
choice«?» = x > 0 ? 1 : "missing"
typed«Int32?» = nil.as(Int32?)
xs«Range(Int32, Int32)» = 1..2
pattern«Regex» = /hi/
object«?» = unknown()
"#,
    );
}

#[test]
fn range_filtering_uses_the_insertion_point_and_utf16() {
    check("def foo(name) : Nil\r\n  \"🔎\"; a¦«Int32» = 1; b«Bool» = false¦\r\nend\r\n");
    check("a = 1\n¦name¦ = 2\nother = 3\n");
    check("def foo(\n  x : Int32,\n  ¦y«String» = \"🧶\"\n)«Bool»\n¦  true\nend\n");
    check("x¦¦ = true\n");
}

#[test]
fn skips_literal_text_discard_targets_and_nonbinding_writes() {
    check(
        r##"# def fake(name)
"not_a_binding = 1"
variable«String» = "literal"
data[1] = 1
object.prop = true
_ = call()
macro wrap(body)
  counter = 42
  {{ body }}
end
"##,
    );
}

#[test]
fn block_parameters_and_parameterless_declarations_have_distinct_anchors() {
    check(
        r#"def visit(& : String ->) : Nil; end
visit do |name«String»|
  copy«String» = name
end
unknown { |_, value«?»| other«?» = value }
def self.answer()«Int32»; 42; end
def enabled?«Bool»; true; end
abstract def load(key«?»)«?»
"#,
    );
}

#[test]
fn use_the_resolved_method_body_at_local_calls_without_guessing_on_cycles() {
    check(
        r#"def echo(input«String»)«String»
  saved«String» = input
  saved
end
copy«String» = echo("hi")
def twice«Int32»
  base«Int32» = 2
  base + base
end
answer«Int32» = twice
def cycle«?»
  cycle
end
unknown«?» = cycle
"#,
    );
    check(
        r#"def choose(flag«Bool»)«?»
  flag ? 1 : "other"
end
result«?» = choose(true)
"#,
    );
}

#[test]
fn proc_captures_and_untyped_output_bindings() {
    check(
        r#"increment«Int32» = 1
callback«Proc(Int32, Int32)» = ->(n : Int32) { n + increment }
LibC.read(out result«?»)
LibC.read(out _)
"#,
    );
}

#[test]
fn class_fields_are_visible_after_assignment_and_not_reannotated() {
    check(
        r#"class Store
  @@total«Int32» = 0
  @@total = 1
  count«Int32» = @@total
end
"#,
    );
}
