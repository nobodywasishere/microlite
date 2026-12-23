//! An open receiver can have several valid implementations even when F12
//! cannot identify one definition. None of these queries needs a caller.
use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/main.cr";
const LIB: &str = "file:///app/types.cr";

fn workspace(lib: &str, source: &str) -> (Server, Value) {
    let mut s = Server::default();
    s.index_source(LIB, Some(lib), None);
    let (before, after) = source.split_once('¦').unwrap();
    let pos = json!({
        "line":1 + before.matches('\n').count(),
        "character":before.rsplit('\n').next().unwrap().encode_utf16().count()
    });
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":MAIN,"version":1,"text":format!("require \"./types\"\n{before}{after}")
        }}}),
    );
    (s, pos)
}

fn query(s: &mut Server, pos: &Value, feature: &str) -> Value {
    let mut reply = s
        .request(
            json!({"id":1,"method":format!("textDocument/{feature}"),"params":{
                "textDocument":{"uri":MAIN},"position":pos
            }}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].take()
}

fn lines(s: &mut Server, pos: &Value) -> Vec<u64> {
    let results = query(s, pos, "implementation");
    results
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            assert_eq!(item["uri"], LIB, "{results}");
            let r = &item["range"];
            assert_eq!(r["start"]["line"], r["end"]["line"]);
            assert!(r["end"]["character"].as_u64() > r["start"]["character"].as_u64());
            r["start"]["line"].as_u64().unwrap()
        })
        .collect()
}

fn check(lib: &str, source: &str, expected: &[u64]) {
    let (mut s, pos) = workspace(lib, source);
    assert_eq!(lines(&mut s, &pos), expected, "{source}");
}

const SPEAKERS: &str = r#"abstract class Animal
  abstract def speak : String
end
class Dog < Animal
  def speak : String; "woof"; end
  def wag; end
end
class Cat < Animal
  def speak : String; "meow"; end
end
class Speaker
  def speak; end
end
class Quiet
  private def speak; end
  def self.speak; end
end
class Restricted
  protected def speak; end
end
def speak; end"#;

#[test]
fn unrelated_implementations_remain_visible_whatever_callers_pass() {
    for (calls, defined) in [
        ("", vec![]),
        ("greet(Dog.new)", vec![4]),
        ("greet(Cat.new)\ngreet(Speaker.new)", vec![8, 11]),
        ("greet(false)\ngreet(unknown)", vec![]),
    ] {
        let source = format!("def greet(animal)\n  animal.sp¦eak\nend\n{calls}");
        let (mut s, pos) = workspace(SPEAKERS, &source);
        assert_eq!(lines(&mut s, &pos), [4, 8, 11]);
        let found = query(&mut s, &pos, "definition")
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["range"]["start"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(found, defined, "{calls}");
        assert_eq!(lines(&mut s, &pos), [4, 8, 11]);
    }
}

#[test]
fn same_binding_across_copies_captures_and_helpers_limits_the_candidates() {
    for body in [
        "pet.wag; pet.sp¦eak",
        "alias_pet = pet; alias_pet.wag; pet.sp¦eak",
        "alias_pet = pet; pet.wag; alias_pet.sp¦eak",
        "items.each { pet.wag }; pet.sp¦eak",
        "prepare(pet); pet.sp¦eak",
    ] {
        check(
            SPEAKERS,
            &format!("def prepare(x); x.wag; end\ndef f(pet); {body}; end"),
            &[4],
        );
    }
    for body in [
        "items.each { |pet| pet.wag }; pet.sp¦eak",
        "other.wag; pet.sp¦eak",
        "pet.sp¦eak; pet = other; pet.wag",
        "pet.sp¦eak; pet.half_typed",
        "pet.speak; pet.sp¦eak",
    ] {
        check(SPEAKERS, &format!("def f(pet); {body}; end"), &[4, 8, 11]);
    }
    check(SPEAKERS, "def f(pet); pet.wag(3); pet.sp¦eak; end", &[]);
    check(SPEAKERS, "def f(pet); pet.sp¦eak(1); end", &[]);
}

#[test]
fn restrict_each_receiver_independently_by_named_slots_blocks_and_argument_evidence() {
    let lib = r#"class First
  def use(key, *, hot); end
  def use(key : String, *, hot); end
  def use(key : String, *, hot, &); end
end
class Second
  def use(key, *, hot); end
end
class Third
  def use(key : Int32, *, hot); end
  def use(key : String, *, cold); end
end"#;
    for (args, expected) in [
        (r#"("a", hot: true)"#, &[2, 6][..]),
        ("(1, hot: true)", &[1, 6, 9]),
        ("(key: key, hot: true)", &[2, 6]),
        (r#"("a", hot: true) { 1 }"#, &[3]),
        ("(key, cold: true)", &[10]),
        ("(key, unknown: true)", &[]),
        ("(unknown, hot: true)", &[1, 2, 6, 9]),
    ] {
        check(
            lib,
            &format!("def f(x, key : String); x.us¦e{args}; end"),
            expected,
        );
    }
}

#[test]
fn mixins_inheritance_and_generated_definitions_share_one_location_per_implementation() {
    let lib = r#"module Readable
  def read; end
end
module Writable
  def write(x : Int32); end
end
class Pipe
  include Readable
  include Writable
end
class Other < Pipe
  def write(x : Int32); end
end
class Closed
  include Writable
  private def read; end
end
class Box
  getter read : String
  def write(x : Int32); end
end"#;
    check(
        lib,
        "def copy(port); port.re¦ad; port.write(1); end",
        &[1, 18],
    );
    check(
        lib,
        "def copy(port); port.read; port.wri¦te(1); end",
        &[4, 11, 19],
    );
}

#[test]
fn known_continuations_narrow_the_reader_but_unknown_results_keep_ambiguity() {
    let lib = r#"class Token
  def useful; end
end
class Item
  def empty?; end
end
class Scanner
  def next_item : Token; end
end
class Iterator
  def next_item : Item; end
end"#;
    check(lib, "def f(x); x.next_¦item.useful; end", &[7]);
    check(lib, "def f(x); x.next_¦item.empty?; end", &[10]);
    check(lib, "def f(x); x.next_¦item.unresolved; end", &[7, 10]);
}

#[test]
fn inherited_generic_requirements_are_checked_in_the_candidate_receiver() {
    let lib = r#"module Sink(T)
  def put(value : T); end
end
class Text
  include Sink(String)
  def flush; end
end
class Numbers
  include Sink(Int32)
  def flush; end
end
class Open(T)
  def put(value : T); end
  def flush; end
end"#;
    check(lib, "def f(x); x.put(1); x.fl¦ush; end", &[9, 13]);
    check(lib, r#"def f(x); x.put("a"); x.fl¦ush; end"#, &[5, 13]);
    check(lib, "def f(x); x.p¦ut(1); x.flush; end", &[1, 12]);
}

#[test]
fn edits_replace_structural_candidates_and_unreachable_files_stay_out() {
    let (mut s, pos) = workspace(SPEAKERS, "def f(pet); pet.wag; pet.spe¦ak; end");
    let extra = "class Wolf; def wag; end; def speak; end; end";
    s.index_source("file:///app/unrelated.cr", Some(extra), None);
    assert_eq!(lines(&mut s, &pos), [4]);
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":LIB,"version":1,"text":format!("{SPEAKERS}\n{extra}")
        }}}),
    );
    assert_eq!(lines(&mut s, &pos), [4, 21]);
    s.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":LIB,"version":2},"contentChanges":[{"text":extra}]
    }}));
    assert_eq!(lines(&mut s, &pos), [0]);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":LIB}}}));
    assert_eq!(lines(&mut s, &pos), [4]);
}

#[test]
fn typed_outgoing_arguments_are_bounds_but_incoming_calls_are_not() {
    let lib = format!("{SPEAKERS}\ndef needs_pet(x : Animal); end");
    check(
        &lib,
        "def f(pet); needs_pet(pet); pet.sp¦eak; end\nf(Speaker.new)",
        &[4, 8],
    );
    let inherited = "class Base; def speak; end; end\nclass Dog < Base; end\nclass Speaker; def speak; end; end\ndef needs_pet(x : Dog); end";
    check(inherited, "def f(x); needs_pet(x); x.sp¦eak; end", &[0]);
}

#[test]
fn flow_guards_and_assignments_override_unrelated_structural_matches() {
    for body in [
        "if pet.is_a?(Dog); pet.sp¦eak; end",
        "return unless pet.is_a?(Dog); pet.sp¦eak",
        "pet = Dog.new; pet.sp¦eak",
        "case pet; when Dog; pet.sp¦eak; end",
    ] {
        check(SPEAKERS, &format!("def run(pet); {body}; end"), &[4]);
    }
    check(
        SPEAKERS,
        "def run(pet); if pet.is_a?(Animal); pet.sp¦eak; end; end",
        &[4, 8],
    );
    check(
        SPEAKERS,
        "def run(pet); if pet.is_a?(Dog); pet.wag; end; pet.sp¦eak; end",
        &[4, 8, 11],
    );
}

#[test]
fn conflicting_requirements_do_not_revert_to_all_methods_with_the_same_name() {
    let source = format!("{SPEAKERS}\nclass Bell; def ring; end; end");
    for body in [
        "pet.wag; pet.sp¦eak; pet.ring",
        "pet.ring; pet.sp¦eak; pet.wag",
        "pet.sp¦eak(1); pet.wag",
    ] {
        check(&source, &format!("def f(pet); {body}; end"), &[]);
    }
}

#[test]
fn untyped_setter_and_predicate_requirements_follow_the_same_call_mapping() {
    let lib = r#"class Numeric
  def ready?; end
  def value=(x : Int32); end
end
class Text
  def ready?; end
  def value=(x : String); end
end"#;
    check(lib, "def f(x); x.value = 1; x.re¦ady?; end", &[1]);
    check(lib, "def f(x); x.va¦lue = 1; x.ready?; end", &[2]);
    check(lib, r#"def f(x); x.ready?; x.va¦lue = "hi"; end"#, &[6]);
}

#[test]
fn indexing_and_operators_constrain_other_sends_on_the_input() {
    let lib = r#"class NumberMap
  def keys; end
  def [](key : Int32); end
  def <<(value : Int32); end
end
class TextMap
  def keys; end
  def [](key : String); end
  def <<(value : String); end
end"#;
    check(lib, "def f(x); x[1]; x.ke¦ys; end", &[1]);
    check(lib, r#"def f(x); x["a"]; x.ke¦ys; end"#, &[6]);
    check(lib, r#"def f(x); x.ke¦ys; x << "s"; end"#, &[6]);
    check(lib, r#"def f(x); x[1]; x.ke¦ys; x << "s"; end"#, &[]);
}

#[test]
fn every_typed_destination_must_accept_the_same_receiver() {
    let lib = format!(
        "{SPEAKERS}
def needs_dog(x : Dog); end
def needs_cat(x : Cat); end
def animal(x : Dog | Cat); end
def other(x : Cat | Speaker); end"
    );
    for (left, right, expected) in [
        ("needs_dog", "needs_cat", &[][..]),
        ("animal", "other", &[8]),
        ("animal", "needs_dog", &[4]),
        ("other", "needs_dog", &[]),
    ] {
        for (first, last) in [(left, right), (right, left)] {
            check(
                &lib,
                &format!("def f(pet); {first}(pet); pet.sp¦eak; {last}(pet); end"),
                expected,
            );
        }
    }
}

#[test]
fn typed_mixin_destinations_intersect_even_if_neither_supplies_the_method() {
    let lib = r#"module First; end
module Second; end
class Left
  include First
  def speak; end
end
class Right
  include Second
  def speak; end
end
class Both < Left
  include Second
  def speak; end
end
class AlsoBoth
  include First
  include Second
  def speak; end
end
def one(x : First); end
def two(x : Second); end"#;
    for calls in ["one(pet); two(pet)", "two(pet); one(pet)"] {
        check(
            lib,
            &format!("def f(pet); {calls}; pet.sp¦eak; end"),
            &[12, 17],
        );
    }
}

#[test]
fn a_generic_bound_specializes_the_shared_implementor_in_either_order() {
    let lib = r#"module Sink(T); end
module Buffered; end
class Queue(T)
  include Sink(T)
  include Buffered
  def push(value : T); end
end
def strings(x : Sink(String)); end
def buffered(x : Buffered); end"#;
    for calls in ["strings(q); buffered(q)", "buffered(q); strings(q)"] {
        check(
            lib,
            &format!(r#"def f(q); {calls}; q.pu¦sh("a"); end"#),
            &[5],
        );
        check(lib, &format!("def f(q); {calls}; q.pu¦sh(1); end"), &[]);
    }
}

#[test]
fn branch_requirements_constrain_only_the_selected_send() {
    for (body, expected) in [
        (
            "return unless pet.responds_to?(:speak); pet.sp¦eak",
            &[4, 8, 11][..],
        ),
        ("if pet.responds_to?(:wag); pet.sp¦eak; end", &[4]),
        ("return if pet.responds_to?(:wag); pet.sp¦eak", &[8, 11]),
        (
            "if pet.responds_to?(:wag); pet.speak; end; pet.sp¦eak",
            &[4, 8, 11],
        ),
        ("return if pet.is_a?(Animal); pet.sp¦eak", &[11]),
        ("pet.wag; if pet.is_a?(Animal); pet.sp¦eak; end", &[4]),
        ("if pet.responds_to?(:missing); pet.sp¦eak; end", &[]),
    ] {
        check(SPEAKERS, &format!("def f(pet); {body}; end"), expected);
    }
    let lib = "class Base; def speak; end; end\nclass Dog < Base; def wag; end; end\nclass Other; def speak; end; end";
    check(
        lib,
        "def f(pet); if pet.responds_to?(:wag); pet.sp¦eak; end; end",
        &[0],
    );
}
