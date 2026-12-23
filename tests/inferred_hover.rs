use microlite::Server;
use serde_json::{Value, json};

fn hover(source: &str, lib: &str, compact: bool) -> Value {
    let mut server = Server::default();
    let (left, right) = source.split_once('¦').unwrap();
    let uri = "file:///main.cr";
    server.index_source("file:///lib.cr", Some(lib), None);
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("require \"./lib\"\n{left}{right}\n")
        }}}),
    );
    let pos = json!({"line":1+left.matches('\n').count(),
                     "character":left.rsplit('\n').next().unwrap().encode_utf16().count()});
    let reply = server
        .request(json!({"method":"textDocument/hover","id":1,
            "params":{"textDocument":{"uri":uri},"position":pos,"compactUnknowns":compact}
        }))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

#[test]
fn long_assignment_chains_keep_partial_types_in_both_hover_orders() {
    let mut source = String::from("def extract(flag : Bool)\n  v0 = flag ? 1 : missing\n");
    for i in 1..=18 {
        source.push_str(&format!("  v{i} = v{}\n", i - 1));
    }
    source.push_str("  v18\nend\n");

    let uri = "file:///chain.cr";
    for order in [[0, 2, 1], [1, 2, 0]] {
        let mut server = Server::default();
        server.request(
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":uri,"version":1,"text":source
            }}}),
        );
        for (version, initial, ty) in [(1, "1", "~Int32"), (2, "true", "~Bool")] {
            if version > 1 {
                server.request(json!({"method":"textDocument/didChange","params":{
                    "textDocument":{"uri":uri,"version":version},
                    "contentChanges":[{"text":source.replace("? 1", &format!("? {initial}"))}]
                }}));
            }
            let checks = [
                (0, 5, format!("def extract(flag : Bool) : {ty}")),
                (10, 3, format!("v9 : {ty}")),
                (20, 3, format!("v18 : {ty}")),
            ];
            for i in order {
                let (line, character, expected) = &checks[i];
                let reply = server.request(json!({"method":"textDocument/hover","id":1,
                    "params":{"textDocument":{"uri":uri},"position":{"line":line,"character":character},
                              "compactUnknowns":true}
                })).unwrap();
                assert_eq!(reply["result"]["contents"]["value"], *expected, "{order:?}");
            }
        }
    }
}

#[test]
fn expression_operators_show_the_result_at_every_character() {
    for (left, op, right, expected) in [
        ("", "!", "ready", "Bool"),
        ("nil ", "||", " 3", "Int32"),
        ("false ", "&&", " 3", "Bool"),
        ("value = nil\nvalue ", "||=", " \"x\"", "String"),
        ("value = true\nvalue ", "&&=", " 1", "Bool | Int32"),
        ("1", "..", "3", "Range(Int32, Int32)"),
        ("1", "...", "", "Range(Int32, Nil)"),
        ("value = 1\nvalue ", "+=", " 2", "Int32"),
        (
            "def read(value : String?)\n  value ",
            "||",
            " return nil\nend",
            "String",
        ),
    ] {
        for i in 0..op.len() {
            let source = format!("{left}{}¦{}{right}", &op[..i], &op[i..]);
            let answer = hover(&source, "", true);
            assert_eq!(
                answer["contents"]["value"],
                format!("{op} : {expected}"),
                "{source}"
            );
            let start = left.rsplit('\n').next().unwrap().len();
            assert_eq!(answer["range"]["start"]["character"], start, "{source}");
            assert_eq!(
                answer["range"]["end"]["character"],
                start + op.len(),
                "{source}"
            );
        }
    }
}

#[test]
fn constant_hover_types_preserve_documentation_visibility_and_explicit_annotations() {
    for (source, expected) in [
        ("private D¦EF = 7", "private DEF : Int32 = 7"),
        ("D¦EF       = 7", "DEF : Int32 = 7"),
        ("SIZE : Int64 = 7\nSI¦ZE", "SIZE : Int64 = 7"),
        ("SIZE : Int64 = 7\nx¦ = SIZE", "x : Int64"),
        ("VAL¦UE = missing", "VALUE : _ = missing"),
        ("R¦OW = {1, :a}", "ROW : {Int32, Symbol} = {1, :a}"),
        ("NUM¦S = 1..5", "NUMS : Range(Int32, Int32) = 1..5"),
        (
            "TABLE = [1, unknown]\nT¦ABLE",
            "TABLE : Array(~Int32) = [1, unknown]",
        ),
    ] {
        assert_eq!(
            hover(source, "", true)["contents"]["value"],
            expected,
            "{source}"
        );
    }
    let lib = "module Box\n  # How many.\n  SIZE = 42\nend";
    for (source, lib) in [
        ("module Box\n  # How many.\n  SI¦ZE = 42\nend", ""),
        ("Box::SI¦ZE", lib),
    ] {
        assert_eq!(
            hover(source, lib, true)["contents"]["value"],
            "```crystal\nSIZE : Int32 = 42\n```\n\nHow many."
        );
    }
    assert_eq!(
        hover("B¦ox::SIZE", lib, true)["contents"]["value"],
        "module Box"
    );
}

#[test]
fn active_and_required_constant_initializers_use_lexical_expression_inference() {
    let library = r#"class Array(T)
  def [](index : Int32) : T; end
end
module Catalog
  enum Kind
    Foo
    Bar
  end
  DEFAULT = Kind::Foo
  KINDS = [DEFAULT, Kind::Bar]
  INDEX = begin
    labels = {Kind::Foo => "first", Kind::Bar => "second"}
    labels
  end
  def self.labels
    INDEX
  end
end"#;
    for (read, expected) in [
        ("Catalog::DE¦FAULT", "DEFAULT : Catalog::Kind = Kind::Foo"),
        (
            "Catalog::KI¦NDS",
            "KINDS : Array(Catalog::Kind) = [DEFAULT, Kind::Bar]",
        ),
        ("Catalog::IN¦DEX", "INDEX : Hash(Catalog::Kind, String)"),
        ("it¦em = Catalog::KINDS[0]", "item : Catalog::Kind"),
        (
            "co¦py = Catalog::INDEX",
            "copy : Hash(Catalog::Kind, String)",
        ),
        (
            "re¦ad = Catalog.labels",
            "read : Hash(Catalog::Kind, String)",
        ),
    ] {
        let reader = format!("class Kind; end\nlabels = false\n{read}");
        for (source, lib) in [(format!("{library}\n{reader}"), ""), (reader, library)] {
            assert_eq!(
                hover(&source, lib, true)["contents"]["value"],
                expected,
                "{source}"
            );
        }
    }
    let declaration = library.replace("INDEX =", "IN¦DEX =");
    assert_eq!(
        hover(&declaration, "", true)["contents"]["value"],
        "INDEX : Hash(Catalog::Kind, String)"
    );
}

#[test]
fn constant_initializer_locals_do_not_capture_the_readers_bindings() {
    let library = r#"module Store
  class Entry; end
  TABLE = begin
    data = Hash(String, Entry).new
    ["one", "two"].each do |key|
      data[key] = Entry.new
    end
    data
  end
end"#;
    let source = "class Entry; end\ndata = false\nco¦py = Store::TABLE";
    for (source, lib) in [
        (format!("{library}\n{source}"), ""),
        (source.to_string(), library),
    ] {
        assert_eq!(
            hover(&source, lib, true)["contents"]["value"],
            "copy : Hash(String, Store::Entry)",
            "{source}"
        );
    }
}

#[test]
fn constant_factories_resolve_overloads_from_the_initializer_arguments() {
    let library = r#"class Factory
  def self.create(x : Int32) : String; ""; end
  def self.create(x : String) : Int32; 1; end
end
NAME = Factory.create(1)
SIZE = Factory.create("abc")
OPEN = Factory.create(unknown)"#;
    for (source, expected) in [
        ("co¦py = NAME", "copy : String"),
        ("co¦py = SIZE", "copy : Int32"),
        ("co¦py = OPEN", "copy : _"),
    ] {
        assert_eq!(hover(source, library, true)["contents"]["value"], expected);
        let active = format!("{library}\n{source}");
        assert_eq!(hover(&active, "", true)["contents"]["value"], expected);
    }
}

#[test]
fn constant_cycles_stop_at_unknown_without_losing_independent_members() {
    let library = "FIRST = SECOND\nSECOND = FIRST\nROW = {FIRST, 42}";
    for (source, expected) in [
        ("F¦IRST", "FIRST : _ = SECOND"),
        ("R¦OW", "ROW : {_, Int32} = {FIRST, 42}"),
    ] {
        assert_eq!(hover(source, library, true)["contents"]["value"], expected);
        let active = format!("{library}\n{source}");
        assert_eq!(hover(&active, "", true)["contents"]["value"], expected);
    }
}

#[test]
fn hovering_an_overload_uses_only_its_own_signature_docs_and_return_paths() {
    let source = r#"module Syntax
  class Empty; end
  class Group
    # No input.
    def self.wrap(obj : Nil)
      Empty.new
    end
    # Several inputs.
    def self.wr¦ap(obj : Array)
      case obj.size
      when 0
        Empty.new
      when 1
        obj.first
      else
        new obj
      end
    end
    def self.wrap(obj : String)
      obj
    end
  end
end"#;
    let lib = "class Syntax::Group\n  def self.wrap(obj : Int32); false; end\nend";
    for (compact, result) in [
        (true, "~(Syntax::Empty | Syntax::Group)"),
        (false, "Syntax::Empty | Syntax::Group | _"),
    ] {
        let h = hover(source, lib, compact);
        assert_eq!(
            h["contents"]["value"],
            format!("```crystal\ndef self.wrap(obj : Array) : {result}\n```\n\nSeveral inputs."),
            "{h}"
        );
        assert_eq!(
            h["range"],
            json!({"start":{"line":9,"character":13},"end":{"line":9,"character":17}})
        );
    }
    let first = source
        .replace('¦', "")
        .replace("wrap(obj : Nil)", "w¦rap(obj : Nil)");
    assert_eq!(
        hover(&first, lib, true)["contents"]["value"],
        "```crystal\ndef self.wrap(obj : Nil) : Syntax::Empty\n```\n\nNo input."
    );
    let last = source
        .replace('¦', "")
        .replace("wrap(obj : String)", "w¦rap(obj : String)");
    assert_eq!(
        hover(&last, lib, true)["contents"]["value"],
        "def self.wrap(obj : String) : String"
    );
}

#[test]
fn declaration_hover_shares_parameter_and_result_types_with_inlay_inference() {
    for (source, expected) in [
        (
            "def ec¦ho(value); value; end\necho(42)",
            "def echo(value : ~Int32) : ~Int32",
        ),
        ("def ec¦ho(value); value; end", "def echo(value)"),
        (
            "private def te¦xt(\n  str = \"hi\",\n  times : Int32 = 2\n); str; end",
            "private def text(\n  str : String = \"hi\",\n  times : Int32 = 2\n) : String",
        ),
        ("def al¦ways(); true; end", "def always() : Bool"),
        ("def ye¦s; true; end", "def yes : Bool"),
        (
            "def sa¦me(item : T) : T forall T; item; end",
            "def same(item : T) : T forall T",
        ),
        (
            "def te¦st(item : T) forall T; false; end",
            "def test(item : T) : Bool forall T",
        ),
        (
            "def wh¦ich(flag : Bool); return 1 if flag; \"\"; end",
            "def which(flag : Bool) : Int32 | String",
        ),
    ] {
        let h = hover(source, "", true);
        assert_eq!(h["contents"]["value"], expected, "{source}: {h}");
    }
}

#[test]
fn call_hover_uses_the_selected_result_across_files_and_preserves_restrictions() {
    let lib = "class Paint\n  def mix(n : Int32); true; end\n  def mix(n : String); 2; end\n  def give(item); item; end\n  def label : String; \"\"; end\nend";
    for (expr, expected) in [
        ("mi¦x(1)", "def mix(n : Int32) : Bool"),
        ("mi¦x(\"a\")", "def mix(n : String) : Int32"),
        ("gi¦ve(42)", "def give(item) : Int32"),
        ("la¦bel", "def label : String"),
    ] {
        let h = hover(&format!("Paint.new.{expr}"), lib, true);
        assert_eq!(h["contents"]["value"], expected, "{expr}: {h}");
    }
}

#[test]
fn closed_callers_see_partial_results_and_hover_reads_inferred_local_bindings() {
    let lib = "def choose(ok : Bool); ok ? 42 : unfinished; end";
    for (compact, ty) in [(true, "~Int32"), (false, "Int32 | _")] {
        let h = hover("ch¦oose(true)", lib, compact);
        assert_eq!(
            h["contents"]["value"],
            format!("def choose(ok : Bool) : {ty}")
        );
    }
    let source = "def rescue_me; work; rescue failure; fa¦ilure; end";
    assert_eq!(
        hover(source, "", true)["contents"]["value"],
        "failure : Exception"
    );
    let source = "class Box\n  def save\n    @@co¦unt = 5\n  end\nend";
    assert_eq!(
        hover(source, "", true)["contents"]["value"],
        "@@count : Int32?"
    );
}

#[cfg(feature = "trace-types")]
#[test]
fn queries_trace_intermediates_and_compact_labels_without_changing_hover() {
    let mut server = Server::default();
    let uri = "file:///main.cr";
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":r#"class Item; end
def preview(flag : Bool)
  result = flag ? Item.new : unresolved
  group = [result, nil]
  group
end"#}}}),
    );
    microlite::take_type_trace();
    let response = server
        .request(json!({"id":1,"method":"textDocument/hover","params":{
            "textDocument":{"uri":uri}, "position":{"line":4,"character":3},"compactUnknowns":true
        }}))
        .unwrap();
    assert_eq!(
        response["result"]["contents"]["value"],
        "group : Array(~Item?)"
    );
    let types = microlite::take_type_trace();
    for expected in [
        "Item.class",
        "Item | _",
        "Item | Nil | _",
        "_",
        "Array(Item | Nil | _)",
        "Array(~Item?)",
    ] {
        assert!(
            types.iter().any(|ty| ty == expected),
            "{expected} absent from {types:?}"
        );
    }
}

#[test]
fn extended_module_factories_construct_the_receiving_subclass() {
    let lib = r#"module Loader
  def load
    new(root: "src")
  end
end
class Base
  extend Loader
  protected def initialize(*, root = nil)
    nil
  end
end
class Config < Base
end"#;
    let hover =
        |source: &str| hover("it¦em = Config.load", source, true)["contents"]["value"].clone();
    assert_eq!(hover(lib), "item : Config");
    assert_eq!(
        hover(&lib.replace("new(root: \"src\")", "new()")),
        "item : Config"
    );
    assert_eq!(
        hover(&lib.replace(
            "class Config < Base",
            "class Config < Base\n  def self.new(*, root = nil) : String; root.to_s; end"
        )),
        "item : String"
    );
}

#[test]
fn implicit_new_on_an_instance_is_an_ordinary_method() {
    let lib = r#"class Example
  def new
    42
  end
  def run
    new()
  end
end"#;
    let result = hover("it¦em = Example.new.run", lib, true);
    assert_eq!(result["contents"]["value"], "item : Int32");
}

#[test]
fn implicit_casts_bind_the_selected_parameter_type() {
    let lib = "enum Shade; BrightRed; Blue; end
alias Byte = UInt8
alias Id = Int64 | String
def pair(number : Byte, color : Shade); {number, color}; end
def widen(n : Id); n; end
def ratio(n : Float32); n; end
def smaller(n : Int8); n; end
def signed(n : Int32); n; end
def both(n : Float64 | Int32); n; end";
    for (expr, expected) in [
        ("pair(color: :bright_red, number: 0xff)", "{UInt8, Shade}"),
        ("smaller(-128)", "Int8"),
        ("widen(1)", "Int64"),
        ("widen(num)", "Int64"),
        ("ratio(1.5)", "Float32"),
        ("ratio(5)", "Float32"),
        ("ratio(num)", "Float32"),
        ("signed(num)", "Int32"),
        ("ratio(1_u64)", "Float32"),
        ("both(1)", "Int32"),
    ] {
        let source = format!("num = 1_u16\nanswer = {expr}\nans¦wer");
        let h = hover(&source, lib, false);
        assert_eq!(
            h["contents"]["value"],
            format!("answer : {expected}"),
            "{expr}"
        );
    }
}

#[test]
fn implicit_casts_require_one_representable_destination() {
    let lib = "enum Shade; Blue; end
def byte(x : UInt8); x; end
def ratio(x : Float32); x; end
def paint(x : Shade); x; end
def signed(x : Int32); x; end
def two(x : Int8 | UInt8); x; end
def pick(x : UInt8); true; end
def pick(x : Int8); true; end";
    for expr in [
        "byte(256)",
        "byte(-1)",
        "byte(1.5)",
        "byte(n)",
        "byte(true)",
        "signed(unsigned)",
        "ratio(n)",
        "paint(:red)",
        "paint(sym)",
        "two(3)",
        "pick(3)",
    ] {
        let source = format!("n = 1\nunsigned = 1_u32\nsym = :blue\nanswer = {expr}\nans¦wer");
        let h = hover(&source, lib, false);
        assert_eq!(h["contents"]["value"], "answer : _", "{expr}");
    }
}

#[test]
fn direct_matches_precede_implicit_casts() {
    let lib = "def pick(x : Int8); true; end
def pick(x : UInt8); :symbol; end
def pick(x : Int32); 'c'; end
def choose(x); x; end
def choose(x : Float32); true; end";
    for (expr, ty) in [("pick(1)", "Char"), ("choose(1.0)", "Float64")] {
        let h = hover(&format!("answer = {expr}\nans¦wer"), lib, false);
        assert_eq!(h["contents"]["value"], format!("answer : {ty}"), "{expr}");
    }
}

#[test]
fn closed_methods_unpack_tuple_arguments_at_the_call_site() {
    let lib = "def interior(items); head, *middle, tail = items; middle; end
def ending(a, b); head, *empty, tail = a, b; tail; end
def right(a, b); left, right = a, b; right; end";
    for (expr, expected) in [
        ("interior({1, 'a', 'b', true})", "Tuple(Char, Char)"),
        ("interior({1, 2})", "Tuple()"),
        ("interior([1, 2, 3])", "Array(Int32)"),
        ("ending(1, :ok)", "Symbol"),
        ("right(1, true)", "Bool"),
    ] {
        let h = hover(&format!("answer = {expr}\nans¦wer"), lib, false);
        assert_eq!(
            h["contents"]["value"],
            format!("answer : {expected}"),
            "{expr}"
        );
    }
}

#[test]
fn compound_assignment_updates_its_original_local() {
    let lib = "def fallback(word : String?); word ||= \"x\"; word; end";
    for (src, ty) in [
        ("a = nil\na ||= 'a'\nanswer = a", "Char"),
        ("n = 2\nn /= 1\nanswer = n", "Float64"),
        ("answer = fallback(nil)", "String"),
        ("answer = fallback(\"yes\")", "String"),
    ] {
        let h = hover(&format!("{src}\nans¦wer"), lib, false);
        assert_eq!(h["contents"]["value"], format!("answer : {ty}"), "{src}");
    }
}

#[test]
fn typeof_evaluates_expression_types_in_their_lexical_scope() {
    let h = hover(
        "class Box(T)\n  def pair\n    entry = uninitialized Tuple(T, typeof(1))\n    ent¦ry\n  end\nend",
        "",
        false,
    );
    assert_eq!(h["contents"]["value"], "entry : Tuple(T, Int32)");
    for (expr, ty) in [
        ("typeof(a, 2)", "Int32.class"),
        ("typeof(a, label)", "(Int32 | String).class"),
        ("typeof(`printf test`)", "String.class"),
        ("typeof(a.to_s)", "String.class"),
        (
            "uninitialized StaticArray(typeof(a, 2), 2)",
            "StaticArray(Int32, 2)",
        ),
        ("uninitialized Pointer(typeof(label))", "Pointer(String)"),
        (
            "uninitialized Tuple(typeof(a), typeof(label))",
            "Tuple(Int32, String)",
        ),
    ] {
        let src = format!("a = 1\nlabel = \"yes\"\nanswer = {expr}\nans¦wer");
        let h = hover(&src, "struct Int32; def to_s : String; end; end", false);
        assert_eq!(h["contents"]["value"], format!("answer : {ty}"), "{expr}");
    }
}

#[test]
fn special_variable_reads_keep_capture_optionality_and_process_status() {
    for (expr, ty) in [
        ("$~", "Regex::MatchData"),
        ("$0", "String"),
        ("$12", "String"),
        ("$2?", "String?"),
        ("$?", "Process::Status"),
    ] {
        let src = format!("`true`\nif \"hello\" =~ /(he)(llo)/\n  v = {expr}\n  ¦v\nend");
        let h = hover(&src, "", false);
        assert_eq!(h["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
    let lib = "def status; `true`; $?; end";
    let h = hover("v = typeof(status)\n¦v", lib, false);
    assert_eq!(h["contents"]["value"], "v : Process::Status.class");
}

#[test]
fn quoted_named_tuple_labels_match_literal_strings_and_symbols() {
    for (key, ty) in [
        ("\"first name\"", "String"),
        (":\"first name\"", "String"),
        ("age", "_"),
        (":age", "Int32"),
    ] {
        let src = format!(
            r#"row = {{"first name": "Ada", age: 42}}
v = row[{key}]
¦v"#
        );
        let h = hover(&src, "", false);
        assert_eq!(h["contents"]["value"], format!("v : {ty}"), "{key}");
    }
}

#[test]
fn closed_methods_project_tuple_keys_from_their_arguments() {
    let lib = r#"def label(row : {name: String, age: Int32})
  row[:name]
end
def last(row)
  row[-1]
end
def first(row : Tuple(_, String))
  row[0]
end
def second(row : {String, Int32}?)
  row.try(&.[1])
end
def optional(row)
  row[:other]?
end
def dynamic(row, key)
  row[key]
end
def untyped(row)
  row[:name]
end"#;
    for (expr, ty) in [
        (r#"label({name: "Ada", age: 42})"#, "String"),
        (r#"label({age: 42, name: "Ada"})"#, "String"),
        (r#"label({age: 42, wrong: "Ada"})"#, "_"),
        (r#"label({name: 2, age: 42})"#, "_"),
        (r#"last({1, "x"})"#, "String"),
        (r#"first({1_u8, "x"})"#, "UInt8"),
        (r#"second(true ? nil : {"x", 1})"#, "Int32?"),
        (r#"second({"x", 1})"#, "Int32"),
        ("second(nil)", "Nil"),
        ("optional({age: 42})", "Nil"),
        ("dynamic({1, true}, 0)", "_"),
        ("untyped({age: 42, name: true})", "Bool"),
    ] {
        let h = hover(&format!("v = {expr}\n¦v"), lib, false);
        assert_eq!(h["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
}

#[test]
fn closed_field_and_yield_reads_share_tuple_indexing() {
    let lib = r#"class Record
  @fields : {name: String, code: Symbol}
  @pair : {String, Int32}?
  def name; @fields[:name]; end
  def age; @pair.try(&.[1]); end
end
def visit(row, &)
  yield row[0]
end"#;
    for (expr, ty) in [("name", "String"), ("age", "Int32?")] {
        let h = hover(&format!("v = Record.new.{expr}\n¦v"), lib, false);
        assert_eq!(h["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
    let h = hover("visit({:ok, 1}) { |v| ¦v }", lib, false);
    assert_eq!(h["contents"]["value"], "v : Symbol");
}

#[test]
fn positional_and_named_splats_use_only_the_reaching_tuple_at_each_call() {
    let lib = r#"def unpack(*items, **options)
  size = options[:size]
  {items[1], size}
end
def take(first, second, *, size)
  {first, second, size}
end
def pass(**options)
  options
end"#;
    let prefix = r#"args = {1, "tea"}
opts = {size: 4_u8}"#;
    for (expr, ty) in [
        ("unpack(*args, **opts)", "{String, UInt8}"),
        ("unpack(1, :ok, size: true)", "{Symbol, Bool}"),
        ("unpack(*{1, true}, **{size: :ok})", "{Bool, Symbol}"),
        ("take(*args, **opts)", "{Int32, String, UInt8}"),
        ("pass(**opts)", "{size: UInt8}"),
        ("pass", "NamedTuple()"),
        (r#"pass(**{"first word": 1})"#, r#"{"first word": Int32}"#),
    ] {
        let h = hover(&format!("{prefix}\nv = {expr}\n¦v"), lib, false);
        assert_eq!(h["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
    let h = hover(
        &format!("{prefix}\nargs = {{false, 1}}\nv = unpack(*args, **opts)\n¦v"),
        lib,
        false,
    );
    assert_eq!(h["contents"]["value"], "v : {Int32, UInt8}");
    for update in ["args = unknown", "args = {2, true} if flag"] {
        let h = hover(
            &format!("{prefix}\n{update}\nv = unpack(*args, **opts)\n¦v"),
            lib,
            false,
        );
        assert_eq!(h["contents"]["value"], "v : {_, _}", "{update}");
    }
}

#[test]
fn method_pointers_select_overloads_from_parameter_types_and_bound_receivers() {
    let lib = r#"def format(x : Int32); "number"; end
def format(x : String); :text; end
def echo(x); x; end
def widen(x : Int64); x; end
def wrap(value : T) : Array(T) forall T; [value]; end
class Widget
  def size : Int32; end
  def size(unit : Symbol) : Float64; end
  def self.build : Widget; end
end"#;
    for (expr, ty) in [
        ("->format(Int32)", "Proc(Int32, String)"),
        ("->format(String)", "Proc(String, Symbol)"),
        ("->echo(Int32)", "Proc(Int32, Int32)"),
        ("->widen(Int32)", "Proc(Int32, Int64)"),
        ("->wrap(Bool)", "Proc(Bool, Array(Bool))"),
        ("->item.size", "Proc(Int32)"),
        ("->item.size(Symbol)", "Proc(Symbol, Float64)"),
        ("->Widget.build", "Proc(Widget)"),
        ("->format(Bool)", "_"),
        ("->format", "_"),
        ("->item.size(String)", "_"),
        ("->missing(Int32)", "_"),
    ] {
        let h = hover(&format!("item = Widget.new\nv = {expr}\n¦v"), lib, false);
        assert_eq!(h["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
    let h = hover("fn = ->format(Int32)\nv = fn.call(1)\n¦v", lib, false);
    assert_eq!(h["contents"]["value"], "v : String");
    let h = hover("fn = ->format(Int32)\nv = fn.call\n¦v", lib, false);
    assert_eq!(h["contents"]["value"], "v : _");
}

#[test]
fn named_collection_literals_specialize_only_open_generic_constructors() {
    let lib = "class Group(T); end
class Mapping(K, V); end
class Fixed; end
class Factory; def self.new; Fixed.new; end; end
class NeedsArg; def initialize(x); end; end
module Outer; class Queue(Item); end; end";
    for (expr, ty) in [
        ("Group{1, 2, 3}", "Group(Int32)"),
        ("Group{a, :ok}", "Group(Int32 | Symbol)"),
        ("Group(UInt8){1, 2}", "Group(UInt8)"),
        ("Mapping{1 => \"x\", 2 => \"y\"}", "Mapping(Int32, String)"),
        ("Outer::Queue{a}", "Outer::Queue(Int32)"),
        ("Fixed{1, true}", "Fixed"),
        ("Factory{1, true}", "Fixed"),
        ("NeedsArg{1}", "_"),
        ("Mapping{1, 2}", "_"),
        ("Missing{1, 2}", "_"),
    ] {
        let src = format!("a = 1\nanswer = {expr}\nans¦wer");
        let h = hover(&src, lib, false);
        assert_eq!(h["contents"]["value"], format!("answer : {ty}"), "{expr}");
    }
}

#[test]
fn macro_type_bindings_follow_the_receiver_through_inheritance_and_aliases() {
    let lib = r#"class Parent
  macro build
    {{@type}}.new
  end
end
class Child < Parent; end
class Bag(T)
  macro make(*args)
    {% if T < Number %}
      {{T}}.new
    {% else %}
      {{T.stringify}}
    {% end %}
  end
end
alias BytesBag = Bag(UInt8)
alias StringBag = Bag(String)
struct Number; end
struct UInt8 < Number; end
class String; end"#;
    for (expr, ty) in [
        ("Child.build", "Child"),
        ("BytesBag.make(3)", "UInt8"),
        ("StringBag.make(3)", "String"),
    ] {
        let h = hover(&format!("result = {expr}\nres¦ult"), lib, false);
        assert_eq!(h["contents"]["value"], format!("result : {ty}"), "{expr}");
    }
}

#[test]
fn a_macro_can_test_an_optional_block_or_yield_without_naming_it() {
    let lib = r#"macro emit(value, &block)
  {% if block %}
    {{yield value}}
  {% else %}
    {{value}}
  {% end %}
end
macro wrap
  {{yield}}
end
def strict(&block)
  1
end"#;
    for (expr, ty) in [
        ("emit(3)", "Int32"),
        ("emit(3) { |x| { {{x}}, :ok } }", "{Int32, Symbol}"),
        ("wrap { 1_u8 }", "UInt8"),
        ("strict()", "_"),
    ] {
        let h = hover(&format!("result = {expr}\nres¦ult"), lib, false);
        assert_eq!(h["contents"]["value"], format!("result : {ty}"), "{expr}");
    }
}

#[test]
fn an_unresolved_default_does_not_hide_independent_local_return_evidence() {
    let src = r#"class Listener
  def listen : Nil
  end
end
module App
  def self.run(args = settings)
    configure(args)
    return unless running?
    server = Listener.new
    server.listen unless testing?
  end
end
answer = App.run(1)
ans¦wer"#;
    assert_eq!(hover(src, "", false)["contents"]["value"], "answer : Nil");
}

#[test]
fn magic_constants_and_call_site_defaults_have_literal_types() {
    let lib = "def location(file = __FILE__, line = __LINE__, dir = __DIR__, last = __END_LINE__)
  {file, line, dir, last}
end
def optional(value = 1_u8)
  value
end";
    for (expr, ty) in [
        ("__FILE__", "String"),
        ("__DIR__", "String"),
        ("__LINE__", "Int32"),
        ("__END_LINE__", "_"),
        ("location", "{String, Int32, String, Int32}"),
        ("location(unknown)", "{_, Int32, String, Int32}"),
        (
            "location(\n  :file, last: :finish\n)",
            "{Symbol, Int32, String, Symbol}",
        ),
        ("optional", "UInt8"),
        ("optional(false)", "Bool"),
        ("optional(unknown)", "_"),
    ] {
        for (source, dep) in [(lib, ""), ("", lib)] {
            let h = hover(&format!("{source}\nanswer = {expr}\nans¦wer"), dep, false);
            assert_eq!(
                h["contents"]["value"],
                format!("answer : {ty}"),
                "{expr} {dep}"
            );
        }
    }
    for (src, label) in [
        ("file = __F¦ILE__", "__FILE__ : String"),
        ("dir = ¦__DIR__", "__DIR__ : String"),
        ("line = __LI¦NE__", "__LINE__ : Int32"),
        (
            "def span(last = __END_L¦INE__); last; end",
            "__END_LINE__ : Int32",
        ),
    ] {
        assert_eq!(hover(src, "", false)["contents"]["value"], label, "{src}");
    }
}

#[test]
fn inline_macro_methods_use_their_own_scope_and_specialized_arguments() {
    let lib = r#"struct Number; end
struct Int32 < Number; end
class String; end
def storage(value : T) forall T
  {% if T < Number %}
    :number
  {% else %}
    {{T.stringify}}
  {% end %}
end
def project(external internal)
  {% begin %}
    return {internal, :ok}
  {% end %}
end
def independent
  {% begin %}
    secret
  {% end %}
end
class Settings
  def initialize(@enabled : Bool)
  end
  def fields
    {% for field in @type.instance_vars %}
      return { {{field.name.stringify}}, @{{field.name}} }
    {% end %}
  end
end
"#;
    for (expr, ty) in [
        ("storage(1)", "Symbol"),
        ("storage(\"a\")", "String"),
        ("storage(unknown)", "_"),
        ("project(external: 5_u8)", "{UInt8, Symbol}"),
        ("independent", "_"),
        ("Settings.new(true).fields", "{String, Bool}"),
    ] {
        for (source, dep) in [(lib, ""), ("", lib)] {
            let h = hover(
                &format!("{source}\ninternal = secret = false\nanswer = {expr}\nans¦wer"),
                dep,
                false,
            );
            assert_eq!(
                h["contents"]["value"],
                format!("answer : {ty}"),
                "{expr} {dep}"
            );
        }
    }
}

#[test]
fn call_hover_disambiguates_declared_return_types_and_constructors() {
    let lib = "module Web\n  class Response; end\n  class Context\n    def response : Response; Response.new; end\n  end\nend";
    for (expr, expected) in [
        ("Web::Context.new.res¦ponse", "response : Web::Response"),
        ("Web::Context.n¦ew", "new : Web::Context"),
    ] {
        let h = hover(&format!("class Response; end\n{expr}"), lib, true);
        assert!(
            h["contents"]["value"].as_str().unwrap().contains(expected),
            "{h}"
        );
    }
}

#[test]
fn generic_hover_separates_field_specializations_from_the_declaration() {
    let source =
        "class Pool(T)\n  @idle = [] of T\n  def run\n    copy = @idle\n    co¦py\n  end\nend";
    let lib =
        "module Store\n  class Record; end\n  class Client\n    @pool : Pool(Record)\n  end\nend";
    let h = hover(source, lib, true);
    let text = h["contents"]["value"].as_str().unwrap();
    assert!(
        text.contains("copy : Array(T)") && text.contains("copy : Array(Store::Record)"),
        "{h}"
    );
    let call = source
        .replace("copy = @idle\n    co¦py", "pi¦ck")
        .replace("  def run", "  def pick : T?; nil; end\n  def run");
    let h = hover(&call, lib, true);
    assert!(
        h["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("pick : Store::Record?"),
        "{h}"
    );
    let inferred = call.replace("pick : T?; nil", "pick; @idle");
    let h = hover(&inferred, lib, true);
    let text = h["contents"]["value"].as_str().unwrap();
    assert!(
        text.contains("def pick : Array(T)") && text.contains("pick : Array(Store::Record)"),
        "{h}"
    );
    for other in [
        "Pool(String) | Bool",
        "Bool | Pool(String)",
        "Pool(String)?",
    ] {
        let conflicting = format!("{lib}\nclass Other\n  @other : {other}\nend");
        assert_eq!(
            hover(source, &conflicting, true)["contents"]["value"],
            "copy : Array(T)",
            "{other}"
        );
    }
    let alias = format!(
        "{lib}\nalias OtherPool = Pool(String)\nclass Other\n  def initialize(@other : OtherPool); end\nend"
    );
    assert_eq!(
        hover(source, &alias, true)["contents"]["value"],
        "copy : Array(T)"
    );
    let two = format!("{lib}\nclass Other\n  @pool : Pool(String)\nend");
    assert_eq!(
        hover(&inferred, &two, true)["contents"]["value"],
        "def pick : Array(T)"
    );
    assert_eq!(
        hover(source, &two, true)["contents"]["value"],
        "copy : Array(T)"
    );
}

#[test]
fn qualified_type_paths_follow_included_constants() {
    let lib = "module Protocol\n  module Frames\n    class Open; end\n  end\nend\nmodule Client\n  include Protocol\nend";
    let source = "def read(item : Client::Frames::Open)\n  it¦em\nend";
    assert_eq!(
        hover(source, lib, true)["contents"]["value"],
        "item : Protocol::Frames::Open"
    );
    let shadow = format!("{lib}\nclass Client::Frames::Open; end");
    assert_eq!(
        hover(source, &shadow, true)["contents"]["value"],
        "item : Client::Frames::Open"
    );
}

#[test]
fn hover_on_a_parameter_shows_what_callers_pass() {
    let source =
        "class Store\n  private def put(item)\n    it¦em\n  end\n  def run\n    put(1)\n  end\nend";
    let h = hover(source, "", true);
    assert_eq!(h["contents"]["value"], "item : ~Int32");
    let two = source.replace("put(1)", "put(1)\n    put(false)");
    assert_eq!(
        hover(&two, "", true)["contents"]["value"],
        "item : ~(Bool | Int32)"
    );
}

#[test]
fn included_namespace_shadows_the_entire_subtree() {
    let lib = r#"module Old
  module Frames
    class Open; end
  end
end
module New
  module Frames; end
end
module Client
  include Old
  include New
end"#;
    let source = "def read(item : Client::Frames::Open)\n  it¦em\nend";
    assert_eq!(
        hover(source, lib, true)["contents"]["value"],
        "item : New::Frames::Open"
    );
    let nested = format!(
        "{lib}\nmodule More\n  class Open; end\nend\nmodule New::Frames\n  include More\nend"
    );
    assert_eq!(
        hover(source, &nested, true)["contents"]["value"],
        "item : More::Open"
    );
}

#[test]
fn top_level_constants_take_precedence_over_includes() {
    let source = "def read(value : Item)\n  val¦ue\nend";
    let lib = "module Types\n  class Item; end\nend\ninclude Types";
    assert_eq!(
        hover(source, lib, true)["contents"]["value"],
        "value : Types::Item"
    );
    let shadow = format!("{lib}\nclass Item; end");
    assert_eq!(
        hover(source, &shadow, true)["contents"]["value"],
        "value : Item"
    );
}

#[test]
fn earlier_includes_qualify_later_includes_without_reentering_lineage() {
    let lib = r#"module Outer
  module Inner
    class Item; end
    include Outer
  end
end
include Outer
include Inner"#;
    let source = "def read(value : Item)\n  val¦ue\nend";
    assert_eq!(
        hover(source, lib, true)["contents"]["value"],
        "value : Outer::Inner::Item"
    );
}

#[test]
fn cyclic_mixins_do_not_reenter_pending_scope_queries() {
    let lib = r#"module First
  include Second
  include Other
end
module Second
  class Item; end
  include First
  include Other
end
module Other; end"#;
    let source = "def read(value : First::Item)\n  val¦ue\nend";
    assert_eq!(
        hover(source, lib, true)["contents"]["value"],
        "value : Second::Item"
    );
}

#[test]
fn shorthand_subscripts_dispatch_the_enclosing_method() {
    for method in ["try", "transform"] {
        for (body, expected) in [
            (": Bool; true", "Bool"),
            ("; yield self", "String"),
            ("; yield({1})", "Int32"),
        ] {
            let lib = format!(
                "class Basket\n def [](key : Int32) : String; \"x\"; end\n def {method}(&) {body}; end\nend\nclass Client\n def basket : Basket; Basket.new; end\n def run; basket.{method}(&.[0]); end\nend"
            );
            let h = hover("v = Client.new.run\n¦v", &lib, false);
            assert_eq!(h["contents"]["value"], format!("v : {expected}"), "{lib}");
        }
    }
}

#[test]
fn self_class_calls_dispatch_inherited_and_overloaded_factories() {
    let lib = r#"class Base
  def make; self.class.new(1); end
  def label; self.class.label; end
end
class Child < Base
  def self.new(key : Int32) : Bool; true; end
  def self.new(key : String) : String; key; end
  def self.label : Symbol; :child; end
end"#;
    for (method, expected) in [("make", "Bool"), ("label", "Symbol")] {
        let h = hover(
            &format!("def read(x : Child)\n v = x.{method}\n ¦v\nend"),
            lib,
            false,
        );
        assert_eq!(h["contents"]["value"], format!("v : {expected}"));
    }
}
