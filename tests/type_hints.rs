use microlite::Server;
use serde_json::{Value, json};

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
            expected.push(json!({"position":point(&text), "kind":1, "label": format!(": {ty}").trim_end(), "paddingLeft":true}));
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

// The first assignment introduces a variable or field, so its label covers
// the values assigned later. Reads keep the type that reaches them.
#[test]
fn an_assignment_shows_the_types_assigned_later() {
    check(
        r#"def make«Int32»
  1
end
name«Int32 | String» = make
copy«Int32» = name
if ready
  name = "meow"
end
after«Int32 | String» = name
other«Int32 | _» = 1
other = unknown
"#
        .replace("Int32 | _", "~Int32")
        .as_str(),
    );
    check(
        r#"class First; end
class Second; end
class Example
  @bar«Int32 | String» = 1
  @baz«First | Second» = First.new
  def initialize
    @bar«Int32 | String» = "2" if ready
  end
  def baz=(other : First | Second)«First | Second»
    @baz«First | Second» = other
  end
end
"#,
    );
    // Blocks share outer variables and keep their own.
    check(
        r#"def run(list : Array(Int32)) : Nil
  last«Int32?» = nil
  list.each { last = 1 }
  after«Int32?» = last
  list.each { inner«Char» = 'c' }
  inner«String» = "x"
end
"#,
    );
}

// Expectations match typeof in Crystal 1.22.3.
#[test]
fn a_captured_variable_can_hold_any_value_written_after_the_capture() {
    check(
        r#"def write : Nil
  a«Int32 | String» = 1
  before«Int32» = a
  f«Proc(Nil)» = ->{ a = "s"; nil }
  after«Int32 | String» = a
end
def write_after : Nil
  a«Int32 | String» = 1
  f«Proc(Int32 | String)» = ->{ a }
  a = "s"
  after«Int32 | String» = a
end
def write_before : Nil
  a«Int32 | String» = 1
  a = "s"
  f«Proc(String)» = ->{ a }
  after«String» = a
end
def count : Nil
  a«Int32» = 1
  f«Proc(Nil)» = ->{ a += 1; nil }
  after«Int32» = a
end
"#,
    );
}

// Expectations match typeof in Crystal 1.22.3.
#[test]
fn a_call_sees_the_values_a_proc_can_assign_in_the_method() {
    check(
        r#"def last(list : Array(String))«String?»
  found«String?» = nil
  update«Proc(String, String)» = ->(entry : String) { found = entry }
  list.each { |entry«_»| update.call(entry) }
  found
end
result«String?» = last(["a"])
def own(x : Int32)«Int32»
  f«Proc(String, Nil)» = ->(x : String) { x = "s"; nil }
  x
end
kept«Int32» = own(1)
"#,
    );
}

// Expectations match typeof in Crystal 1.22.3.
#[test]
fn array_and_tuple_results_type_each_element_at_the_call() {
    check(
        r#"module Entry(T)
  abstract def first : T
  def wrap«Array(_)»
    [first]
  end
  def pair«{_, Int32}»
    {first, 1}
  end
end
class Box(T)
  include Entry(T)
  getter first : T
  def initialize(@first : T); end
end
class TextBox < Box(String); end
list«Array(String)» = TextBox.new("x").wrap
pair«{String, Int32}» = TextBox.new("x").pair
def rows(& : Int32 -> T)«Array(T)» forall T
  [yield 3]
end
made«Array(String)» = rows { |n«Int32»| "a" }
def mixed«Array(Float64 | String)»
  v«Float64» = 1.5
  [v, "a"]
end
both«Array(Float64 | String)» = mixed
"#,
    );
}

// Expectations match typeof in Crystal 1.22.3.
#[test]
fn a_tuple_case_narrows_each_value_by_its_own_pattern() {
    check(
        r#"def parts(first : Int32 | String, second : String?) : Nil
  case {first, second}
  when {Int32, _}
    a«Int32» = first
    b«String?» = second
  when {_, Nil}
    c«String» = first
    d«Nil» = second
  else
    e«String» = first
    f«String» = second
  end
  case {first, second}
  when {Int32, nil}
    g«Int32» = first
    h«Nil» = second
  else
    i«Int32 | String» = first
    j«String?» = second
  end
  case {first, second}
  when {String, String}, {String, Nil}
    k«String» = first
    l«String?» = second
  end
end
"#,
    );
}

#[test]
fn a_loop_can_carry_a_later_write_back_to_a_read() {
    check(
        r#"def run(list : Array(Int32), x : Int32) : Nil
  s«Char | Int32 | String» = 1
  while ready
    inside«Int32 | String» = s
    s = "x"
  end
  after«Int32 | String» = s
  s = 'c'
  reset«Char» = s
  list.each { x = "s" }
  y«Int32 | String» = x
end
"#,
    );
}

// Crystal repeats the block or proc, so one pass over a write that starts
// from the variable only proves the type when it adds nothing new.
#[test]
fn a_write_that_uses_its_own_variable_keeps_the_type_partial() {
    check(
        r#"class Object
  def to_s : String
  end
end
class String
  def size : Int32
  end
  def strip : String
  end
end
def block(list : Array(Int32)) : Nil
  s«Int32 | String» = "a"
  list.each { s = s.to_s.size }
  after«~(Int32 | String)» = s
  same«String» = "a"
  list.each { same = same.strip }
  same_after«String» = same
  n«Int32» = 0
  list.each { n += 1 }
  n_after«Int32» = n
  unknown«~Int32» = 0
  list.each { unknown = unknown.missing }
  unknown_after«~Int32» = unknown
end
def capture : Nil
  n«Float64 | Int32» = 1
  f«Proc(Nil)» = ->{ n /= 2; nil }
  after«~(Float64 | Int32)» = n
end
"#,
    );
}

#[test]
fn callers_follow_an_edited_write_to_a_repeated_variable() {
    let uri = "file:///app/main.cr";
    let open = |text: &str| {
        let mut server = Server::default();
        server.request(json!({"method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"version":1,"text":text}
        }}));
        server
    };
    let hints = |server: &mut Server| {
        server
            .request(json!({"method":"textDocument/inlayHint", "id":1, "params":{
                "textDocument":{"uri":uri},
                "range":{"start":{"line":0,"character":0},"end":{"line":8,"character":0}}
            }}))
            .unwrap()["result"]
            .clone()
    };
    for write in ["[1].each { x = 2 }", "f = ->{ x = 2; nil }"] {
        let number = format!("def q\n  x = 1\n  y = x\n  {write}\n  z = x\n  z\nend\nw = q\n");
        let string = number.replace("x = 2", "x = \"s\"");
        for (before, after) in [(&number, &string), (&string, &number)] {
            let mut edited = open(before);
            hints(&mut edited);
            edited.request(json!({"method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":after}]
            }}));
            assert_eq!(hints(&mut edited), hints(&mut open(after)), "{after}");
        }
    }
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
        r#"def show(thing«_») : Nil
  _ = thing
  a«_» = thing
  other«_» = unknown
  if person«_» = fetch
    puts person
  end
  list.each { |item«_»| puts item }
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
  def initialize(@name«String», note«String» = "hi")
    @name = note
  end
  def read : Nil
    @data«String?» = "abc"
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
options«» = {size: x, ready: y}
items«Array(String)» = [a, "there"]
table«Hash(Int32, String)» = {1 => "one", 2 => "two"}
strings«» = [] of String
flags«» = {} of String => Bool
mixed«Array(Int32 | String)» = [1, "two"]
nullable«Array(String?)» = ["x", nil, "x"]
mapping«Hash(Int32 | String, Bool | Symbol)» = {1 => true, "two" => :maybe}
unresolved«Array(~Int32)» = [1, unknown]
choice«Int32 | String» = x > 0 ? 1 : "missing"
typed«Int32?» = nil.as(Int32?)
xs«Range(Int32, Int32)» = 1..2
pattern«Regex» = /hi/
object«_» = unknown()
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
unknown { |_, value«_»| other«_» = value }
def self.answer()«Int32»; 42; end
def enabled?«Bool»; true; end
abstract def load(key«_»)«_»
"#,
    );
}

#[test]
fn use_the_resolved_method_body_at_local_calls_without_guessing_on_cycles() {
    check(
        r#"def echo(input«~String»)«~String»
  saved«~String» = input
  saved
end
copy«String» = echo("hi")
def twice«Int32»
  base«Int32» = 2
  base + base
end
answer«Int32» = twice
def cycle«_»
  cycle
end
unknown«_» = cycle
"#,
    );
    check(
        r#"def choose(flag«~Bool»)«Int32 | String»
  flag ? 1 : "other"
end
result«Int32 | String» = choose(true)
"#,
    );
}

#[test]
fn proc_captures_and_untyped_output_bindings() {
    check(
        r#"increment«Int32» = 1
callback«Proc(Int32, Int32)» = ->(n : Int32) { n + increment }
LibC.read(out result«_»)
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
  @@label : String
  @@label = "store"
  count«Int32» = @@total
end
"#,
    );
}

const ARRAYS: &str = r#"module Enumerable(T)
  def minmax : {T, T}; end
  def minmax? : {T?, T?}; end
  abstract def each(& : T ->)
  def each_with_index(offset = 0, &)
    i = offset
    each do |e|
      yield e, i
      i += 1
    end
  end
end
module Indexable(T)
  include Enumerable(T)
  def [](index : Int); fetch(index) { raise IndexError.new }; end
  def []?(index : Int); fetch(index, nil); end
end
module Indexable::Mutable(T)
  include Indexable(T)
end
class Array(T)
  include Indexable::Mutable(T)
  def map(& : T -> U) : Array(U) forall U; end
  def [](range : Range) : Array(T); end
  def []?(range : Range) : Array(T)?; end
  def [](start : Int, count : Int) : Array(T); end
  def []?(start : Int, count : Int) : Array(T)?; end
end
"#;

#[test]
fn a_generic_constructor_already_shows_the_type_inferred_from_typeof() {
    check("class Container(T); end\nitem«Int32» = 1\nresult«» = Container(typeof(item)).new");
}

#[test]
fn generic_indexing_distinguishes_element_slice_and_ambiguous_calls() {
    check(&format!(
        "{ARRAYS}¦{}¦",
        r#"
def read(items : Array(String?), i : Int32, r : Range(Int32, Int32), unknown«_») : Nil
  single«String?» = items[0]
  optional«String?» = items[i]?
  slice«Array(String?)» = items[0..2]
  part«Array(String?)?» = items[r]?
  chunk«Array(String?)» = items[i, 1]
  unclear«_» = items[unknown]
end
def nested(items : Array(Array(Int32))) : Nil
  n«Int32» = items[0][1]
  m«Int32?» = items[1][0]?
end
"#
    ));
}

#[test]
fn record_accessors_and_enumerable_index_keep_concrete_types() {
    check(&format!(
        "{ARRAYS}¦{}¦",
        r#"
module Forecast
  record Hour, time : Time, temperature : Float64 do
    def stamp«Time»
      time
    end
  end
end
def render(hours : Array(Forecast::Hour), attrs : Array(String?)) : Nil
  readings«Array(Float64)» = hours.map(&.temperature)
  low«Float64», high«Float64» = readings.minmax
  missing«Array(_)» = hours.map(&.unknown)
  readings.each_with_index do |reading«Float64», i«Int32»|
    current«Time» = hours[i].time
    attr«String?» = attrs[i]
  end
  hours.each_with_index(1_i64) { |_, offset«Int64»| offset }
end
"#
    ));
}

#[test]
fn tuples_specialize_before_destructuring_and_literal_arrays_retain_their_elements() {
    check(&format!(
        "{ARRAYS}¦{}¦",
        r#"
values«Array(Int32)» = [1, 2]
first«Int32» = values[0]
mixed«Array(Int32 | String)» = [1, "two"]
element«Int32 | String» = mixed[0]
subset«Array(Int32 | String)» = mixed[0..1]
small«Int32», large«Int32» = values.minmax
both«{Int32?, Int32?}» = values.minmax?
left«Int32?», right«Int32?» = both
x«_», y«_», z«_» = both
def limits(rows : Array(Array(String?))) : Nil
  low«Array(String?)», high«Array(String?)» = rows.minmax
  label«String?» = high[0]
end
"#
    ));
}

#[test]
fn expression_macro_hints_use_the_callers_namespace_and_keep_partial_unions() {
    check(
        r#"module Templates
  class Book; end
  macro make; Book.new; end
  macro pick(a, b); {{ b }}; end
  macro title(x); ({{ x }}).title; end
  macro fallback(x); ({{ x }} || "fallback"); end
  macro pair(val); { {{ val }}, 123 }; end
  macro wrap; {{ yield }}; end
  macro raw; "text"; end
  macro spliced; {{ 42 }}; end
  macro unknown(val); {{ val.title }}; end
end
class Scope
  include Templates
  class Book
    def title : String; "book"; end
  end
  def preview(item : Book, flag : Bool)«~String»
    a«Scope::Book» = pick(b: item, a: 0)
    b«String» = title(a)
    c«Scope::Book» = Templates.make
    d«String» = fallback(nil)
    e«{Scope::Book, Int32}» = pair(item)
    f«Scope::Book» = wrap { item }
    g«String» = raw
    h«Int32» = spliced
    i«_» = unknown(item)
    j«~Scope::Book» = flag ? item : missing
    k«~String» = title(j)
    k
  end
end"#,
    );
}

#[test]
fn splat_assignments_project_the_prefix_capture_and_suffix() {
    check(
        r#"head«Int32», *middle«Tuple(Char, Char)», tail«Bool» = {1, 'a', 'b', true}
pair«{Int32, Bool}» = {head, tail}
*h«Tuple(Int32)», last«Bool» = pair
first«Int32», *empty«Tuple()», end_value«Bool» = pair
one«Int32», *rest«Tuple(String, Symbol)» = 3, "four", :five
*all«Tuple(Int32, Bool)» = pair
n«Int32», *values«Array(Int32)» = [1, 2, 3]
"#,
    );
}
#[test]
fn compound_assignment_reads_the_previous_value_and_updates_later_reads() {
    check(
        r#"def choose(slot : String?, flag : Bool) : Nil
  before«String?» = slot
  slot ||= "none"
  after«String» = slot
  flag &&= 1
  result«Bool | Int32» = flag
end
x«Float64 | Int32» = 1
x /= 2
half«Float64» = x
wrapped«Int32» = 1
wrapped &*= 2
later«Int32» = wrapped
"#,
    );
}

#[test]
fn assignment_condition_with_fallback() {
    check(
        r#"def use(input : String?) : Nil
  unless value = input
    value = "fallback"
  end
  ¦copy«String» = value¦
end"#,
    );
    check(
        r#"def use(input : String?) : Nil
  if value = input
    puts value
  else
    value = "fallback"
  end
  ¦copy«String» = value¦
end"#,
    );
    check(
        r#"def use(input : String?, ready : Bool) : Nil
  unless value = input
    value = "fallback" if ready
  end
  ¦copy«String?» = value¦
end"#,
    );
}

#[test]
fn declared_metaclass_results_dispatch_on_the_class() {
    check(
        r#"class Driver
  def self.key : String
    "driver"
  end
  def key : Int32
    1
  end
end
def driver_class(name) : Driver.class
  raise "unknown"
end
def app(name : String)
  ¦driver«Driver» = driver_class(name).new
  key«String» = driver_class(name).key
  id«Int32» = driver.key¦
end"#,
    );
}

#[test]
fn metaclass_results_resolve_in_the_declaring_namespace() {
    check(
        r#"module Registry
  class Driver
  end
  def self.lookup : Driver.class
    Driver
  end
end
class Factory(T)
  def kind : T.class
    T
  end
end
¦driver«Registry::Driver» = Registry.lookup.new
item«Registry::Driver» = Factory(Registry::Driver).new.kind.new¦"#,
    );
}

#[test]
fn captured_block_fields_keep_their_callable_signature() {
    check(
        r#"class Factory(T)
  def initialize(&@build : Int32 -> T)
  end
  def create
    ¦result«T» = @build.call(1)
    wrong_arity«_» = @build.call¦
  end
end"#,
    );
    check(
        r#"class Factory
  def initialize(&@build : -> String)
  end
  def create
    ¦result«String» = @build.call¦
  end
end"#,
    );
}
