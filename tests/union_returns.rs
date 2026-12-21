use microlite::Server;
use serde_json::{Value, json};

fn returned(source: &str, call: &str, expected: &str) {
    let mut server = Server::default();
    server.index_source("file:///lib.cr", Some(source), None);
    let uri = "file:///demo.cr";
    let text = format!("require \"./lib\"\nresult = {call}\nresult\n");
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":1,"text":text}
    }}));
    let answer = |method: &str, params: Value| {
        json!({"id":1,
            "method": format!("textDocument/{method}"), "params":params
        })
    };
    let hover = server
        .request(answer(
            "hover",
            json!({
                "textDocument":{"uri":uri}, "position":{"line":2,"character":2}
            }),
        ))
        .unwrap();
    assert_eq!(
        hover["result"]["contents"]["value"],
        format!("result : {expected}"),
        "{source}\n{call}\n{hover}"
    );
    let hints = server.request(answer("inlayHint", json!({
        "textDocument":{"uri":uri}, "range":{"start":{"line":1,"character":0},"end":{"line":1,"character":7}}
    }))).unwrap();
    assert_eq!(
        hints["result"][0]["label"],
        format!(": {expected}"),
        "{source}\n{call}\n{hints}"
    );
}

#[test]
fn callers_see_all_reachable_return_types_from_closed_files() {
    for (body, expected) in [
        ("if a\n return 1\nend\n\"\"", "Int32 | String"),
        ("return :yes unless a\ntrue", "Bool | Symbol"),
        ("if a; 1; else; \"two\"; end", "Int32 | String"),
        (
            "return 1 if a; return :two unless a; nil",
            "Int32 | Symbol | Nil",
        ),
        ("a ? :yes : 1.5", "Float64 | Symbol"),
        ("return if a; 2", "Int32?"),
        (
            "case a\nwhen true\n 1\nwhen false\n :two\nend",
            "Int32 | Symbol | Nil",
        ),
        ("return :done; unknown", "Symbol"),
        ("raise \"error\" if a; 2", "Int32"),
        ("raise \"error\"", "NoReturn"),
        ("1 rescue false", "Bool | Int32"),
        ("1\nrescue\n:failed\nelse\ntrue", "Bool | Symbol"),
        (
            "return 1 if a; :done\nrescue\nfalse",
            "Bool | Int32 | Symbol",
        ),
        ("a ? 1 : unknown", "~Int32"),
        ("return unknown if a; nil", "~Nil"),
        ("1\nrescue\nunknown", "~Int32"),
        ("return unknown(a) if a; :ok", "~Symbol"),
        ("a ? missing(a) : unknown", "_"),
        ("return 1 if a; pick(true)", "Int32"),
        ("pick(true)", "_"),
    ] {
        returned(
            &format!("def pick(a : Bool)\n{body}\nend"),
            "pick(true)",
            expected,
        );
    }
}

#[test]
fn closed_helpers_preserve_results_through_cleanup() {
    returned(
        "class Item; end
         def compute(disabled : Bool)
           return if disabled
           parsed = Item.new
           cache(parsed)
           parsed
         ensure
           if handle
             handle.free
           end
         end",
        "compute(false)",
        "Item?",
    );
    for (body, expected) in [
        ("1; rescue; false; ensure; :cleanup", "Bool | Int32"),
        ("begin; 1; ensure; :cleanup; end", "Int32"),
        ("1 ensure :cleanup", "Int32"),
        ("1; ensure; raise", "NoReturn"),
        ("1; ensure; return :invalid if a", "_"),
        ("1; ensure; items.each { return :invalid }", "_"),
        ("1; ensure; break", "_"),
        ("1; ensure; next", "_"),
    ] {
        returned(
            &format!("def pick(a : Bool)\n{body}\nend"),
            "pick(true)",
            expected,
        );
    }
}

#[test]
fn closed_file_local_results_join_only_the_writes_that_can_reach_them() {
    for (body, expected) in [
        ("value = 1; value = :ok if a; value", "Int32 | Symbol"),
        ("value = 1; value = missing if a; value", "~Int32"),
        ("value = 1 if a; value", "Int32?"),
        ("value = a ? 1 : :ok; value", "Int32 | Symbol"),
        (
            "value = 1; if a; value = :ok; else; value = false; end; value",
            "Bool | Symbol",
        ),
        ("value = 1; value = :ok if a; value = false; value", "Bool"),
        ("a = 1 if a; a", "Bool | Int32"),
        (
            "value = 1; items.each { value = false }; value",
            "Bool | Int32",
        ),
        (
            "value = 1; items.each { |value| value = false }; value",
            "Int32",
        ),
    ] {
        returned(
            &format!("def pick(a : Bool)\n{body}\nend"),
            "pick(true)",
            expected,
        );
    }
}

#[test]
fn an_overload_with_the_same_arity_is_not_assumed_to_be_recursive() {
    let source = "def pick(a : Bool); return 1 if a; pick(2); end\ndef pick(a : Int32); :ok; end";
    returned(source, "pick(true)", "~Int32");
}

#[test]
fn returned_parameters_are_bound_at_the_call_site_even_in_alternatives() {
    let source = "def choose(a : Bool, left, right)\n  return left if a\n  right\nend";
    returned(source, "choose(true, :ok, 1)", "Int32 | Symbol");
    returned(
        source,
        "choose(right: 1, a: false, left: :ok)",
        "Int32 | Symbol",
    );
    returned(source, "choose(false, 3, unknown)", "~Int32");
    returned(source, "choose(false, 3, 5)", "Int32");
    returned(source, "choose(false, nil, :ok)", "Symbol?");
}

#[test]
fn union_members_keep_their_namespace_generic_arguments_and_nilability() {
    let source = r#"module Data
  class User; end
  class Guest; end
  alias Viewer = User | Guest
  class Container(T)
    getter item : T
    def read(flag : Bool)
      return item if flag
      User.new
    end
  end
  def self.viewer : Viewer; end
end"#;
    returned(source, "Data.viewer", "Data::Guest | Data::User");
    returned(
        source,
        "Data::Container(Data::Guest?).new.read(true)",
        "Data::Guest | Data::User | Nil",
    );
}

#[test]
fn collection_literal_elements_are_joined_before_return_alternatives() {
    returned(
        "def rows; [1, :ok, nil]; end",
        "rows",
        "Array(Int32 | Symbol | Nil)",
    );
    returned(
        "def rows; {1 => :ok, 2 => false}; end",
        "rows",
        "Hash(Int32, Bool | Symbol)",
    );
    returned(
        "def rows; [] of String | Int32; end",
        "rows",
        "Array(Int32 | String)",
    );
    returned(
        "def rows(a); a ? [:one] : [2]; end",
        "rows(true)",
        "Array(Int32) | Array(Symbol)",
    );
}

#[test]
fn block_values_survive_forwarding_locals_and_early_returns_in_closed_files() {
    let library = r#"
def monitor(&)
  before
  result = yield
  after
  result
end
def choose(flag, &)
  return nil if flag
  yield
end
def visit(item, &)
  yield item
end
"#;
    returned(library, "monitor { 1 }", "Int32");
    returned(
        library,
        "monitor { next 1 if check; \"value\" }",
        "Int32 | String",
    );
    returned(library, "monitor { missing }", "_");
    returned(library, "choose(false) { :ok }", "Symbol?");
    returned(library, "visit(42) { |n| n }", "Int32");
    returned(library, "visit(42) { |n| check ? n : missing }", "~Int32");
}

#[test]
fn tuple_slots_keep_their_own_receiver_and_argument_evidence() {
    let library = r#"
class Worker
  def process(item)
    one
    two
    three
    four
    five
    six
    seven
    eight
    nine
    {item, self}
  end
end
def envelope(value)
  {true, {value, missing}}
end
"#;
    returned(library, "Worker.new.process(7)", "{Int32, Worker}");
    returned(library, "Worker.new.process(missing)", "{_, Worker}");
    returned(library, "envelope(:key)", "{Bool, {Symbol, _}}");
}

#[test]
fn closed_block_forwarding_projects_a_shorthand_chain_once() {
    let library = "class Holder\n getter child : Child\nend\nclass Child\n def code : String; end\nend\ndef visit(item, &); yield item; end";
    returned(library, "visit(Holder.new, &.child.code)", "String");
}

#[test]
fn local_tuple_slots_refine_the_summary_without_erasing_call_specific_fields() {
    let source = r#"class Reader
  def read; 1; end
end
def wrap(&)
  result = yield
  result
end
def make(item)
  reader = wrap { Reader.new }
  {item, reader}
end
n, target = make(1)
other, _ = make("str")
target.read
"#;
    let uri = "file:///main.cr";
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":source}}}));
    let hints=server.request(json!({"method":"textDocument/inlayHint","id":1,"params":{"textDocument":{"uri":uri},"range":{"start":{"line":11,"character":0},"end":{"line":13,"character":0}}}})).unwrap();
    let labels: Vec<_> = hints["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["kind"] == 1)
        .map(|x| x["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, [": Int32", ": Reader", ": String"]);
    let def=server.request(json!({"method":"textDocument/definition","id":2,"params":{"textDocument":{"uri":uri},"position":{"line":13,"character":8}}})).unwrap();
    assert_eq!(def["result"][0]["range"]["start"]["line"], 1, "{def}");
}

#[test]
fn closed_methods_can_return_a_member_of_a_field_or_getter() {
    let lib = r#"module Shop
  class Page(T)
    def entry : T; end
    def entry(&) : Bool; end
    def entry(i : Int32) : String; end
  end
  class Index(T)
    getter page : Page(T)
    def read; @page.entry; end
    def from_getter; page.entry; end
    def from_alias; current = @page; current.entry; end
    def choose; flag ? page.entry : missing; end
    def with_arg; page.entry(0); end
    def with_block; page.entry { 1 }; end
    def shadow(page); page.entry; end
    def changed; page = @page; page = unknown; page.entry; end
    def ambiguous; page = @page; page = unknown if flag; page.entry; end
    def cycle; cycle.entry; end
  end
end"#;
    for (call, ty) in [
        ("read", "Int32"),
        ("from_getter", "Int32"),
        ("from_alias", "Int32"),
        ("choose", "~Int32"),
        ("with_arg", "_"),
        ("with_block", "Bool"),
        ("shadow(something)", "_"),
        ("changed", "_"),
        ("ambiguous", "_"),
        ("cycle", "_"),
    ] {
        returned(lib, &format!("Shop::Index(Int32).new.{call}"), ty);
    }
    returned(
        &lib.replace("def entry : T", "private def entry : T"),
        "Shop::Index(Int32).new.read",
        "_",
    );
}

#[test]
fn closed_methods_refine_a_field_alias_inside_its_guard_only() {
    let lib = r#"class Row
  def entry : String; end
end
class Wrapper
  getter row : Row?
  def read
    if current = @row
      if valid?
        return current.entry
      else
        ::raise "invalid"
      end
    end
    ::raise "missing"
  end
  def read?
    if current = @row
      current.entry
    end
  end
  def unchecked
    current = @row
    current.entry
  end
  def after_guard
    if current = @row
      notify
    end
    current.entry
  end
end"#;
    returned(lib, "Wrapper.new.read", "String");
    returned(lib, "Wrapper.new.read?", "String?");
    returned(lib, "Wrapper.new.unchecked", "~String");
    returned(lib, "Wrapper.new.after_guard", "~String");
}

#[test]
fn explicit_underscores_do_not_erase_other_type_arguments_or_nil() {
    returned("def pick : String | Nil | _; end", "pick", "~String?");
    returned(
        "def pick : Array(String | _); end",
        "pick",
        "Array(~String)",
    );
    returned("def pick : {String?, _}; end", "pick", "{String?, _}");
    returned("def pick(value : _); value; end", "pick(1)", "Int32");
}

#[test]
fn closed_methods_retain_each_binding_in_an_assignment_chain() {
    for name in ["first", "second", "third"] {
        returned(
            &format!("def build\n first = second = third = 42\n {name}\nend"),
            "build",
            "Int32",
        );
    }
    returned(
        "def choose(flag, table)\n item = false\n if flag\n table[0] = item = 1\n end\n item\nend",
        "choose(unknown, unknown)",
        "Bool | Int32",
    );
}

#[test]
fn uncalled_wrappers_instantiate_symbolic_sends_without_reversing_overload_precedence() {
    let lib = r#"class String
  def strip : String; self; end
end
def parse(value : Int32); 1; end
def parse(value); ""; end
def clean(x); parse(x).strip; end
def string_or_number; flag ? "ok" : 1; end
def identity(x); x; end
def forward(x); identity(identity(x)); end
def no_args; 1; end
def via_empty_call; no_args(); end
def choose(key : String, *, item : Symbol); item; end
def choose(key : Int32, *, item); key; end
def wrap(x, y); choose(x, item: y); end
def pair(x : T, y : U) : {U, T} forall T, U; end
def flip(x, y); pair(x, y); end"#;
    for (expr, expected) in [
        ("clean(1)", "_"),
        (r#"clean("hello")"#, "String"),
        ("clean(string_or_number)", "~String"),
        ("via_empty_call", "Int32"),
        ("forward(42)", "Int32"),
        ("forward(:value)", "Symbol"),
        ("wrap(1, :yes)", "Int32"),
        (r#"wrap("hi", :yes)"#, "Symbol"),
        ("flip(1, :hi)", "{Symbol, Int32}"),
    ] {
        returned(lib, expr, expected);
    }
}

#[test]
fn forwarded_nil_assertions_keep_other_members_and_unknowns() {
    let lib = r#"def maybe(x); flag ? x : nil; end
def require_value(x); maybe(x).not_nil!; end
def uncertain(x); flag ? x : missing; end
def forward(x); require_value(uncertain(x)); end"#;
    returned(lib, "require_value(:key)", "Symbol");
    returned(lib, "forward(:key)", "~Symbol");
}

#[test]
fn closed_fallbacks_retain_implicit_calls_and_ignore_exiting_paths() {
    let lib = r#"class Entry
  @label : String?
  def fallback; nil; end
  def label?; @label || fallback; end
  def checked; label? || ::raise "missing"; end
  def checked_local; label? || raise "missing"; end
  def with_default; label? || 0; end
  def unresolved; label? || unknown(1); end
  def explicit; self.label? || false; end
  def qualified; ::label? || 0; end
  def consume(n); 1; end
  def not_a_getter; consume(1) || 0; end
end"#;
    for (name, ty) in [
        ("checked", "String"),
        ("checked_local", "String"),
        ("with_default", "Int32 | String"),
        ("unresolved", "~String"),
        ("explicit", "Bool | String"),
        ("qualified", "~Int32"),
        ("not_a_getter", "~Int32"),
    ] {
        returned(lib, &format!("Entry.new.{name}"), ty);
    }
}

#[test]
fn nil_assertions_dispatch_overrides_on_each_receiver() {
    let lib = r#"class Packet
  def not_nil! : Bool; true; end
  def not_nil!(code : Int32) : Bool; true; end
end
struct Nil
  def not_nil! : NoReturn; raise "nil"; end
  def not_nil!(code : Int32) : String; "empty"; end
end
def packet : Packet?
  flag ? Packet.new : nil
end
def forwarded
  packet.not_nil!
end"#;
    returned(lib, "packet.not_nil!", "Bool");
    returned(lib, "forwarded", "Bool");
    returned(lib, "packet.not_nil!(1)", "Bool | String");
}
