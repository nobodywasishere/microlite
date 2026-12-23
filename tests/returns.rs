use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"module Shop
  class Product
    EMPTY = new
    def available? : Bool; true; end
  end

  class Table(Key, Item)
    @items : Hash(Key, Item)
    getter items
    getter outer : self?

    def [](key : Key)
      if items.has_key?(key)
        return items[key]
      end
      outer.try(&.[key]) || missing
    end

    def missing
      nil
    end
  end

  class Catalog < Table(String, Product)
    def missing
      Product::EMPTY
    end
  end
end
"#;

fn query(lib: &str, main: &str, method: &str) -> Value {
    let mut server = Server::default();
    server.index_source("file:///shop.cr", Some(lib), None);
    let uri = "file:///app.cr";
    let (left, right) = main.split_once('¦').unwrap();
    let pos = json!({"line":1+left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().encode_utf16().count()});
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":format!("require \"./shop\"\n{left}{right}\n"),"version":1}}}));
    let reply = server.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":uri},"position":pos}})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

#[test]
fn closed_shorthand_casts_contribute_only_when_the_method_returns_its_block() {
    let lib = r#"class Object
  def try(&); yield self; end
end
struct Nil
  def try(&block); self; end
end
class String
  def starts_with?(prefix : String) : Bool; end
end
class Location
  def expanded : Location?; end
  def filename : String | Symbol; end
  def original_filename
    expanded.try &.filename.as?(String)
  end
  def name_if_present
    expanded.try(&.filename.as(String))
  end
  def project(&); yield self; end
  def ignore(&); false; end
  def cast(other : Location)
    other.project(&.filename.as(String))
  end
  def ignored(other : Location)
    other.ignore(&.filename.as(String))
  end
end"#;
    let src = r#"def check(location : Location)
  filename = location.original_filename
  return false unless filename
  filename.starts_wi¦th?("lib")
end"#;
    let jump = query(lib, src, "definition");
    assert_eq!(jump[0]["uri"], "file:///shop.cr", "{jump}");
    assert_eq!(jump[0]["range"]["start"]["line"], 7);
    for (call, expected) in [
        ("original_filename", "String?"),
        ("name_if_present", "String?"),
        ("cast(Location.new)", "String"),
        ("ignored(Location.new)", "Bool"),
    ] {
        let code = format!("value = Location.new.{call}\nva¦lue");
        assert_eq!(
            query(lib, &code, "hover")["contents"]["value"],
            format!("value : {expected}"),
            "{call}"
        );
    }
    let other = lib.replace("as?(String)", "as?(Symbol)");
    assert_eq!(query(&other, src, "definition"), json!([]));
}

#[test]
fn inherited_indexer_joins_guarded_reads_recursive_parents_and_overridden_defaults() {
    let src = "if (item = Shop::Catalog.new[\"abc\"]) && !item.avail¦able?\n  item.available?\nend";
    let target = query(LIB, src, "definition");
    assert_eq!(target[0]["uri"], "file:///shop.cr");
    assert_eq!(target[0]["range"]["start"], json!({"line":3,"character":8}));
    assert_eq!(
        query(LIB, src, "hover")["contents"]["value"],
        "def available? : Bool"
    );
    let inside = src
        .replace("avail¦able?", "available?")
        .replace("  item.available?", "  it¦em.available?");
    assert_eq!(
        query(LIB, &inside, "hover")["contents"]["value"],
        "item : Shop::Product"
    );
    let items = query(LIB, &src.replace("avail¦able?", "¦"), "completion");
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "available?"),
        "{items}"
    );
    let direct = "product = Shop::Catalog.new[\"abc\"]\npro¦duct";
    assert_eq!(
        query(LIB, direct, "hover")["contents"]["value"],
        "product : Shop::Product"
    );
}

#[test]
fn nullable_missing_path_requires_a_guard_or_explicit_narrowing() {
    let src = "product = Shop::Table(String, Shop::Product).new[\"abc\"]\npro¦duct";
    assert_eq!(
        query(LIB, src, "hover")["contents"]["value"],
        "product : Shop::Product?"
    );
    let member = src.replace("pro¦duct", "product.avail¦able?");
    assert_eq!(query(LIB, &member, "definition"), json!([]));
    let guard = src.replace("pro¦duct", "if product\n  product.avail¦able?\nend");
    assert_eq!(
        query(LIB, &guard, "definition")[0]["uri"],
        "file:///shop.cr"
    );
}

#[test]
fn a_concrete_alternative_without_the_member_blocks_navigation() {
    let src = "Shop::Catalog.new[\"abc\"].avail¦able?";
    for lib in [
        LIB.replace("Product::EMPTY", "\"unavailable\""),
        LIB.replace("return items[key]", "return 17"),
        LIB.replace("outer.try(&.[key]) || missing", "outer.try(&.[key])"),
        LIB.replace(
            "def [](key : Key)",
            "def [](key : Key)\n      return 0 if key.empty?",
        ),
    ] {
        assert_eq!(query(&lib, src, "definition"), json!([]), "{lib}");
    }
}

#[test]
fn an_unresolved_indexer_path_preserves_known_members_and_uncertainty() {
    for lib in [
        LIB.replace("Product::EMPTY", "absent"),
        LIB.replace("Product::EMPTY", "missing"),
        LIB.replace("Hash(Key, Item)", "Other(Key, Item)"),
        LIB.replace("getter outer : self?", "getter outer : Other?"),
    ] {
        let src = "item = Shop::Catalog.new[\"abc\"]\n";
        assert_eq!(
            query(&lib, &format!("{src}i¦tem"), "hover")["contents"]["value"],
            "item : ~Shop::Product",
            "{lib}"
        );
        assert_eq!(
            query(&lib, &format!("{src}item.avail¦able?"), "definition")[0]["uri"],
            "file:///shop.cr",
            "{lib}"
        );
        assert_eq!(
            query(&lib, &format!("{src}ok = item.available?\n¦ok"), "hover")["contents"]["value"],
            "ok : ~Bool",
            "{lib}"
        );
    }
}

#[test]
fn direct_instance_variable_and_modifier_guard_share_the_same_return_rules() {
    let lib = LIB
        .replace(
            "if items.has_key?(key)\n        return items[key]\n      end",
            "return @items[key] if @items.has_key?(key)",
        )
        .replace("outer.try(&.[key]) || missing", "missing");
    assert_eq!(
        query(&lib, "Shop::Catalog.new[\"abc\"].avail¦able?", "definition")[0]["uri"],
        "file:///shop.cr"
    );
}

#[test]
fn closed_file_return_summaries_include_rescue_alternatives() {
    let source = "class Input; def self.read : String; raise \"error\"; end; end\ndef load; Input.read; rescue; nil; end";
    assert_eq!(
        query(source, "copy = load\nc¦opy", "hover")["contents"]["value"],
        "copy : String?"
    );
    assert_eq!(
        query(
            "def load; 1; rescue; false; end",
            "copy = load\nc¦opy",
            "hover"
        )["contents"]["value"],
        "copy : Bool | Int32"
    );
}

#[test]
fn summarized_class_calls_distinguish_ordinary_and_block_overloads() {
    let lib = r#"class Source
  def initialize(*, enabled : Bool = true); end
  def self.new(*, enabled : Bool = true, &) : String; yield "ok"; end
  def self.open : Int32; 1; end
  def self.open(&) : Bool; yield false; end
  DEFAULT = new
  CONFIGURED = new { |x| x }
end
def build; Source.new(enabled: false); end
def build_with; Source.new(&.to_s); end
def read; Source.open; end
def read_with; Source.open(&.itself); end
def read_attached; Source.open { |x| x }; end"#;
    for (expr, expected) in [
        ("build", "Source"),
        ("Source::DEFAULT", "Source"),
        ("Source::CONFIGURED", "String"),
        ("build_with", "String"),
        ("read", "Int32"),
        ("read_with", "Bool"),
        ("read_attached", "Bool"),
    ] {
        let src = format!("copy = {expr}\nco¦py");
        assert_eq!(
            query(lib, &src, "hover")["contents"]["value"],
            format!("copy : {expected}"),
            "{expr}"
        );
    }
}

#[test]
fn indexed_class_calls_keep_the_argument_list_when_matching_overloads() {
    let lib = r#"class Payload
  def initialize(data); end
  def self.new(data, size) : Bool; end
  def self.new(*, key) : String; end
  def self.load(value, *, raw = false) : Symbol; end
  def self.load(value, *, key) : String; end
  DEFAULT = new(1)
end
def make; Payload.new(1); end
def named; Payload.new(key: "test"); end
def pair; Payload.new(*{1, 2}); end
def keyed; Payload.load(1, key: "test"); end
def defaulted; Payload.load(1); end
def invalid; Payload.new(1, 2, 3); end
def dynamic(items); Payload.new(*items); end"#;
    for (expr, expected) in [
        ("make", "Payload"),
        ("Payload::DEFAULT", "Payload"),
        ("named", "String"),
        ("pair", "Bool"),
        ("keyed", "String"),
        ("defaulted", "Symbol"),
        ("invalid", "_"),
        ("dynamic(missing)", "_"),
    ] {
        let src = format!("copy = {expr}\nco¦py");
        assert_eq!(
            query(lib, &src, "hover")["contents"]["value"],
            format!("copy : {expected}"),
            "{expr}"
        );
    }
}

#[test]
fn delegated_constructors_keep_the_class_that_received_the_factory_call() {
    let lib = r#"module Feed
  class Entry
    def initialize(names : Array, strict = false); end
    def self.new(name : String, strict = false)
      new [name], strict
    end
    def self.build(name)
      self.new(name, true)
    end
    def describe : String; end
  end
  class Special < Entry
    def extra : Bool; end
  end
end
class Store(T)
  def initialize(seed : T); end
  def self.build(item : T)
    new(item)
  end
  def value : T; end
end"#;
    for (call, ty) in [
        ("Feed::Entry.new(\"x\")", "Feed::Entry"),
        ("Feed::Entry.new(unknown)", "Feed::Entry"),
        ("Feed::Entry.build(\"x\")", "Feed::Entry"),
        ("Feed::Special.build(\"x\")", "Feed::Special"),
        ("Store(String).build(\"x\").value", "String"),
    ] {
        let expr = format!("value = {call}\nval¦ue");
        assert_eq!(
            query(lib, &expr, "hover")["contents"]["value"],
            format!("value : {ty}"),
            "{call}"
        );
    }
    assert_eq!(
        query(lib, "Feed::Entry.new(\"x\").des¦cribe", "definition")[0]["range"]["start"]["line"],
        9
    );
    assert_eq!(
        query(lib, "Feed::Special.build(\"x\").ex¦tra", "definition")[0]["range"]["start"]["line"],
        12
    );
}

#[test]
fn delegated_factories_can_finish_in_an_explicit_cast_or_an_early_return() {
    let lib = r#"module Packet
  class Message
    def self.new(buffer : Bytes)
      new(buffer, 0)
    end
    def self.new(raw, offset)
      return raw.as(Message) if offset > 0
      new(offset) { |io| io.write(raw) }
    end
    def self.new(capacity : Int32, &)
      tmp = allocate(capacity)
      yield tmp
      tmp = tmp.as(Message)
      tmp
    end
    def decode : String; end
  end
  class Extended < Message
    def extra : Symbol; end
  end
  class Buffer
    def read
      Message.new(@data)
    end
    def maybe
      @data.as?(Message)
    end
  end
end"#;
    for (expr, expected) in [
        ("buffer.read", "Packet::Message"),
        ("buffer.read.decode", "String"),
        ("buffer.maybe", "Packet::Message?"),
    ] {
        let code = format!("def test(buffer : Packet::Buffer)\n  result = {expr}\n  res¦ult\nend");
        let hover = query(lib, &code, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{hover}"
        );
    }
    let inherited = "def test(data : Bytes)\n  Packet::Extended.new(data).ex¦tra\nend";
    assert_eq!(query(lib, inherited, "definition"), json!([]));
    let conflict = lib.replace("raw.as(Message)", "raw.as(String)");
    let code = "def test(buffer : Packet::Buffer)\n  buffer.read.de¦code\nend";
    assert_eq!(query(&conflict, code, "definition"), json!([]));
}

#[test]
fn delegated_overloads_use_body_evidence_even_with_an_unknown_sibling() {
    let lib = r#"struct Span(T)
  def raw : Pointer(T); end
end
alias Buffer = Span(UInt8)
class Packet
  def self.new(data : Buffer)
    new(data.raw, missing)
  end
  def self.new(raw : UInt8*, length) : self; end
  def self.new(ctx : Context, node) : String; end
  def self.new(ctx : Context) : Bool; end
  def label : String; end
end
struct Item
  def initialize(@data : Buffer); end
  def unpack; Packet.new(@data); end
end
class Array(T)
  def map(& : T -> U) : Array(U) forall U; end
end"#;
    for (expression, expected) in [
        ("Packet.new(data)", "Packet"),
        ("item.unpack", "Packet"),
        ("item.unpack.label", "String"),
        ("items.map(&.unpack)", "Array(Packet)"),
        ("items.map { |item| item.unpack }", "Array(Packet)"),
        ("(flag ? items : missing).map(&.unpack)", "~Array(Packet)"),
    ] {
        for (dependency, inline) in [(lib, ""), ("", lib)] {
            let source = format!(
                "{inline}\ndef read(item : Item, items : Array(Item), data : Buffer, flag : Bool)\n  outbox = {expression}\n  out¦box\nend"
            );
            assert_eq!(
                query(dependency, &source, "hover")["contents"]["value"],
                format!("outbox : {expected}"),
                "{expression}, inline = {}",
                !inline.is_empty()
            );
        }
    }
    for changed in [
        lib.replace("data.raw, missing", "missing, missing"),
        lib.replace("ctx : Context, node", "ctx : UInt8*, node"),
        lib.replace("@data : Buffer", "@data"),
    ] {
        let src = "def test(items : Array(Item))\n  result = items.map(&.unpack)\n  res¦ult\nend";
        assert_eq!(
            query(&changed, src, "hover")["contents"]["value"],
            "result : Array(_)",
            "{changed}"
        );
    }
}

#[test]
fn large_class_calls_keep_named_slots_past_the_input_summary_budget() {
    let names = (0..20).map(|i| format!("arg{i}")).collect::<Vec<_>>();
    let params = names.join(", ");
    let args = names
        .iter()
        .rev()
        .map(|name| format!("{name}: 0"))
        .collect::<Vec<_>>()
        .join(", ");
    let lib = format!(
        "class Wide
  def self.new(*, {params}) : self; end
  def self.new(*, other, **rest) : Bool; end
  def self.build; new({args}); end
end
def make; Wide.new({args}); end"
    );
    for expr in ["make", "Wide.build"] {
        let src = format!("copy = {expr}\nco¦py");
        assert_eq!(
            query(&lib, &src, "hover")["contents"]["value"],
            "copy : Wide",
            "{expr}"
        );
    }
}

#[test]
fn indexed_factory_arguments_keep_uncovered_union_arms_and_ignore_incoming_calls() {
    let lib = r#"class Part
  def self.new(*, data, kind : String) : self; end
  def self.new(*, data, kind : Bool) : Int32; end
  def self.parse(source : String | Symbol)
    new(kind: source, data: missing)
  end
  def self.wrap(source : String | Symbol)
    Part.new(kind: source, data: missing)
  end
end"#;
    for method in ["parse", "wrap"] {
        for (restriction, expected) in [
            (" : String | Symbol", "~Part"),
            (" : String", "Part"),
            (" : String | Bool", "_"),
            ("", "_"),
        ] {
            let body = lib.replace(" : String | Symbol", restriction);
            for extra in ["", "Part.parse(false)\nPart.wrap(:other)\n"] {
                let src = format!("{extra}result = Part.{method}(\"text\")\nres¦ult");
                assert_eq!(
                    query(&body, &src, "hover")["contents"]["value"],
                    format!("result : {expected}"),
                    "{method}{restriction} with {extra:?}"
                );
            }
        }
    }
}

#[test]
fn different_overload_bodies_can_establish_the_same_result_without_inputs() {
    let lib = r#"struct Packet
  def decode : String; end
end
class Source
  def read(key : String, index = 0)
    Packet.new
  end
  def read(key : String, options : NamedTuple? = nil)
    return Packet.new if options
    @raw.as(Packet)
  end
end"#;
    let code = "def test(src : Source)\n  src.read(\"key\").de¦code\nend";
    assert_eq!(
        query(lib, code, "definition")[0]["range"]["start"]["line"],
        1
    );
    for other in ["true", "missing"] {
        let changed = lib.replace("@raw.as(Packet)", other);
        assert_eq!(query(&changed, code, "definition"), json!([]));
    }
}

#[test]
fn partial_numeric_receiver_keeps_uncertainty_when_overloads_agree() {
    let lib = r#"struct Int32
  def write(mode : Int32) : String; end
  def write(mode : Bool); String.new; end
end"#;
    let code = r#"def test(flag : Bool)
  n = flag ? 10 : missing
  value = n.write(unknown)
  val¦ue
end"#;
    let hover = query(lib, code, "hover");
    assert_eq!(hover["contents"]["value"], "value : ~String", "{hover}");
    let conflict = lib.replace("String.new", "true");
    let hover = query(&conflict, code, "hover");
    assert_eq!(hover["contents"]["value"], "value : _", "{hover}");
}

#[test]
fn delegated_factories_need_a_compatible_constructor_and_cannot_assume_arbitrary_new_returns_self()
{
    for body in [
        "def self.new(x); new(x); end",
        "def initialize(x, y); end",
        "def initialize(x, &); end",
        "def self.new(x) : String; \"other\"; end",
        "def initialize(x : Int32); end; def self.new(x : String) : String; x; end",
    ] {
        let lib =
            format!("class Entry\n {body}\n def self.build(x); new(x); end\n def own; end\nend");
        assert_eq!(
            query(&lib, "Entry.build(\"x\").o¦wn", "definition"),
            json!([]),
            "{body}"
        );
    }
    let lib =
        "class Entry; def initialize(x); end; def self.build(x); ::new(x); end; def own; end; end";
    assert_eq!(query(lib, "Entry.build(1).o¦wn", "definition"), json!([]));
}

#[test]
fn complete_static_conditional_factory_branches_must_agree_without_executing_them() {
    let lib = r#"class Element
  def initialize(name, args : Array); end
  def self.new(name, *args : Int32)
    {% if flag?(:target) %}
      new name, [*args] of Int32
    {% else %}
      new name, args.to_a
    {% end %}
  end
  def self.create(*args)
    new "tag", *args
  end
  def mark; self; end
end"#;
    for expr in ["Element.new(\"x\", 1, 2).ma¦rk", "Element.create(1).ma¦rk"] {
        assert_eq!(
            query(lib, expr, "definition")[0]["range"]["start"]["line"],
            12,
            "{expr}"
        );
    }
    for changed in [
        lib.replace("new name, args.to_a", "Other.new(name, args.to_a)"),
        lib.replace("new name, args.to_a", "new name, {{ thing }}"),
        lib.replace("{% else %}\n      new name, args.to_a", ""),
        lib.replace("new name, args.to_a", "new name, args.to_a; nil"),
        lib.replace("new name, args.to_a", "new name, args.to_a, false"),
        lib.replace("new name, args.to_a", "new(name,"),
    ] {
        assert_eq!(
            query(&changed, "Element.new(\"x\", 1, 2).ma¦rk", "definition"),
            json!([]),
            "{changed}"
        );
    }
}

#[test]
fn an_unknown_operand_preserves_other_paths_in_an_overridden_getter() {
    let lib = r#"class Position
  def overlaps?(other : Position) : Bool; end
end
class Element
  property start : Position?
end
class Group < Element
  def start
    @start || @children.first?.try &.start
  end
end"#;
    let src = "def read(item : Element)\n return unless item.is_a?(Group)\n if (first = item.start) && (other = item.start)\n first.over¦laps?(other)\n end\nend";
    assert_eq!(
        query(lib, src, "definition")[0]["range"]["start"]["line"],
        1
    );
    for (body, expected) in [
        ("@start || unsupported(arg)", "~Position"),
        ("unsupported(arg) || @start", "~Position?"),
        ("unsupported(arg) || @start || 1", "~(Int32 | Position)"),
    ] {
        let source = lib.replace("@start || @children.first?.try &.start", body);
        let hover = query(&source, "result = Group.new.start\nre¦sult", "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{source}"
        );
    }
}

#[test]
fn closed_methods_follow_getter_chains_on_the_actual_argument_only() {
    let lib = r#"class Entry
  def title : String; "text"; end
  def title(n : Int32) : Int32; n; end
end
class Other
  def title : Int32; 42; end
end
class Page
  getter entry : Entry
end
def read(other, item)
  item.title
end
def nested(page)
  page.entry.title
end
def replaced(item)
  item = unknown
  item.title
end
def with_arg(item)
  item.title(4)
end"#;
    for (call, expected) in [
        ("read(item: Entry.new, other: 0)", "String"),
        ("read(nil, Other.new)", "Int32"),
        ("with_arg(Entry.new)", "Int32"),
        ("nested(Page.new)", "String"),
        ("read(nil, flag ? Entry.new : Other.new)", "Int32 | String"),
        ("read(nil, flag ? Entry.new : unknown)", "~String"),
    ] {
        let source = format!("value = {call}\nval¦ue");
        assert_eq!(
            query(lib, &source, "hover")["contents"]["value"],
            format!("value : {expected}"),
            "{call}"
        );
    }
    assert_eq!(
        query(lib, "value = replaced(Entry.new)\nval¦ue", "hover")["contents"]["value"],
        "value : _"
    );
}

#[test]
fn closed_methods_keep_typed_collections_through_calls_on_fields_and_locals() {
    let lib = r#"class Array(T)
  def ordered : Array(T); self; end
  def first : T; self[0]; end
end
module Catalog
  class Entry
    def title : String; ""; end
  end
  class Source
    def list : String; ""; end
    def list(query, limit = 20)
      rows = [] of Entry
      query.each { |key| rows << Entry.new }
      rows.ordered
    end
    def list(query, *, raw) : Bool; false; end
    def list(query, &) : String; ""; end
  end
  class Page
    def initialize(@source : Source, @keys : Array(String)); end
    def entries
      @source.list(@keys)
    end
    def bad
      @source.list(@keys, 1, 2)
    end
    def named
      @source.list(@keys, raw: true)
    end
    def splat
      @source.list(*@keys)
    end
    def stale
      rows = [] of Entry
      rows = unknown
      rows.ordered
    end
  end
end"#;
    let prefix = "def view(page : Catalog::Page)\n";
    let target = query(
        lib,
        &format!("{prefix}page.entries.first.ti¦tle\nend"),
        "definition",
    );
    assert_eq!(
        target[0]["range"]["start"],
        json!({"line":6,"character":8}),
        "{target}"
    );
    assert_eq!(
        query(
            lib,
            &format!("{prefix}result = page.named\nres¦ult\nend"),
            "hover"
        )["contents"]["value"],
        "result : Bool"
    );
    for name in ["bad", "splat", "stale"] {
        let source = format!("{prefix}result = page.{name}\nres¦ult\nend");
        assert_eq!(
            query(lib, &source, "hover")["contents"]["value"],
            "result : _",
            "{name}"
        );
    }
}

#[test]
fn calls_in_closed_methods_do_not_leak_a_type_variable_or_discard_variadic_overloads() {
    let lib = r#"class U
  def unrelated; end
end
class Sink
  def take(value : U) : U forall U; value; end
  def self.take(value : U) : U forall U; value; end
  def wrap(value : U) : Array(U) forall U; [value]; end
  def known(value : U) : Bool forall U; true; end
  def copy(value : String); value; end
  def copy(value : Int32); value; end
  def format(value : String) : String; value; end
  def format(*values) : Int32; values.size; end
  def join(head, *tail, debug = false) : String; ""; end
  def required(*values, raw) : String; ""; end
end
class Logger
  def initialize(@sink : Sink); end
  def message; @sink.take("hello"); end
  def label; Sink.take("hello"); end
  def number; @sink.format(3); end
  def list; @sink.wrap(2); end
  def ok; @sink.known(2); end
  def copied; @sink.copy(2); end
  def empty; @sink.join; end
  def many; @sink.join("a", "b", "c"); end
  def missing; @sink.required(1, 2); end
end"#;
    for call in ["message", "label"] {
        let target = query(
            lib,
            &format!("Logger.new(Sink.new).{call}.unrel¦ated"),
            "definition",
        );
        assert_eq!(target, json!([]), "{call}");
    }
    for call in ["label", "missing", "empty"] {
        let source = format!("result = Logger.new(Sink.new).{call}\nres¦ult");
        let hover = query(lib, &source, "hover");
        assert_eq!(hover["contents"]["value"], "result : _", "{call}: {hover}");
    }
    // Projected calls with literal arguments can bind variables and rank overloads.
    for (call, expected) in [
        ("ok", "Bool"),
        ("many", "String"),
        ("message", "String"),
        ("list", "Array(Int32)"),
        ("number", "Int32"),
        ("copied", "Int32"),
    ] {
        let source = format!("result = Logger.new(Sink.new).{call}\nres¦ult");
        let hover = query(lib, &source, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{call}: {hover}"
        );
    }
    // In a live document the original arguments can still disambiguate.
    for (call, expected) in [
        ("message", "String"),
        ("label", "String"),
        ("number", "Int32"),
        ("list", "Array(Int32)"),
        ("copied", "Int32"),
    ] {
        let source = format!("{lib}\nresult = Logger.new(Sink.new).{call}\nres¦ult");
        let hover = query("", &source, "hover");
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{call}: {hover}"
        );
    }
}

#[test]
fn mutually_recursive_summaries_converge_without_erasing_unknown_exits() {
    let lib = "class Loop
  def first
    return 1 if done?
    second
  end
  def second
    return :other if done?
    third
  end
  def third
    first
  end
end";
    for entry in ["first", "second", "third"] {
        for (source, expected) in [
            (lib.to_owned(), "Int32 | Symbol"),
            (lib.replace("return 1", "return missing"), "~Symbol"),
            (lib.replace("return :other", "return nil"), "Int32?"),
        ] {
            let main = format!("value = Loop.new.{entry}\nva¦lue");
            let hover = query(&source, &main, "hover");
            assert_eq!(
                hover["contents"]["value"],
                format!("value : {expected}"),
                "{main}\n{source}"
            );
        }
    }
}

#[test]
fn recursive_summaries_have_receiver_specific_bindings() {
    let lib = "class Loop(T)
  getter value : T
  def first
    return value if done?
    second
  end
  def second
    first
  end
end";
    let main = "pair = {Loop(String).new.first, Loop(Bool).new.second}\npa¦ir";
    let hover = query(lib, main, "hover");
    assert_eq!(hover["contents"]["value"], "pair : {String, Bool}");
}

#[test]
fn indexed_factories_resolve_local_writes_only_from_their_own_body() {
    let lib = r#"class Part
  def self.new(*, data, kind : String) : self; end
  def self.new(*, data, kind : Bool) : Int32; end
  def self.pick(kind : Bool)
    kind = "chosen"
    new(data: missing, kind: kind)
  end
  def self.wrap
    local = false
    Part.new(kind: local, data: missing)
  end
end"#;
    for (call, expected) in [("Part.pick(true)", "Part"), ("Part.wrap", "Int32")] {
        let src = format!("def unused\n  result = {call}\n  res¦ult\nend");
        assert_eq!(
            query(lib, &src, "hover")["contents"]["value"],
            format!("result : {expected}")
        );
    }
}

#[test]
fn factory_shape_still_ranks_unrestricted_fixed_slots_ahead_of_splats() {
    let lib = r#"class Maker
  def self.pick(x) : String; end
  def self.pick(*xs) : Bool; end
end
def make
  Maker.pick(1)
end"#;
    assert_eq!(
        query(lib, "result = make\nres¦ult", "hover")["contents"]["value"],
        "result : String"
    );
}

#[test]
fn uninitialized_locals_contribute_to_closed_factory_summaries() {
    let lib = r#"struct Buffer(T)
  def self.new(& : Int32 -> T)
    storage = uninitialized self
    2.times do |index|
      storage.put(index, yield index)
    end
    storage
  end
  def self.new(value : T)
    new { value }
  end
  def address; end
end"#;
    for expr in ["Buffer(Int32).new(1)", "Buffer(Int32).new { 1 }"] {
        let usage = format!("value = {expr}\n¦value");
        assert_eq!(
            query(lib, &usage, "hover")["contents"]["value"],
            "value : Buffer(Int32)"
        );
        assert_eq!(
            query(lib, &format!("{expr}.ad¦dress"), "definition")[0]["range"]["start"]["line"],
            11
        );
    }
    let other = lib.replace("uninitialized self", "uninitialized String");
    assert_eq!(
        query(&other, "Buffer(Int32).new(1).ad¦dress", "definition"),
        json!([])
    );
}

#[test]
fn collection_factory_chains_keep_the_specialized_receiver() {
    let lib = r#"class Bag(T)
  def initialize(capacity = nil); end
  def self.new(other : Array(T))
    Bag(T).new(other.size).concat(other)
  end
  def concat(items) : self; self; end
  def empty? : Bool; false; end
end
class Other
  def unrelated; end
end"#;
    let result = query(
        lib,
        "items = Bag(String).new([\"x\"])\nitems.¦empty?",
        "completion",
    );
    let items = result.as_array().unwrap();
    assert!(items.iter().any(|i| i["label"] == "empty?"), "{result}");
    assert!(!items.iter().any(|i| i["label"] == "unrelated"));

    let different = lib.replace(
        "concat(items) : self; self",
        "concat(items) : Other; Other.new",
    );
    let result = query(
        &different,
        "items = Bag(String).new([\"x\"])\nitems.¦empty?",
        "completion",
    );
    let items = result
        .as_array()
        .unwrap_or_else(|| result["items"].as_array().unwrap());
    assert!(!items.iter().any(|i| i["label"] == "empty?"), "{result}");
}

#[test]
fn ordinary_signatures_can_contain_the_word_forall() {
    let lib = r#"class Reporter
  def forall_count : Int32
    1
  end
  def label(text = "forall") : String
    text
  end
  def count
    forall_count()
  end
  def title
    label()
  end
end"#;
    for (method, expected) in [("count", "Int32"), ("title", "String")] {
        let result = query(
            lib,
            &format!("value = Reporter.new.{method}\nval¦ue"),
            "hover",
        );
        assert_eq!(
            result["contents"]["value"],
            format!("value : {expected}"),
            "{method}"
        );
    }
}

#[test]
fn indexed_calls_use_the_selected_indexer_return_type() {
    let lib = r#"class Hash(K, V)
  def [](key : Int32) : Bool
    true
  end
end
class Repo
  def get(source : Hash(Int32, String))
    source[1]
  end
end"#;
    let result = query(
        lib,
        "def test(source : Hash(Int32, String))\nvalue = Repo.new.get(source)\nval¦ue\nend",
        "hover",
    );
    assert_eq!(result["contents"]["value"], "value : Bool");
}

#[test]
fn variadic_calls_use_the_selected_body_before_collection_fallbacks() {
    let lib = r#"module Enumerable(T)
  def zip(*others : Indexable | Iterable | Iterator)
    self
  end
end
class Batch
  include Enumerable(String)
end"#;
    let result = query(lib, "value = Batch.new.zip\nval¦ue", "hover");
    assert_eq!(result["contents"]["value"], "value : Batch");
}

#[test]
fn field_subscripts_respect_indexer_results() {
    let lib = r#"class Hash(K, V)
  def [](key : Int32) : Bool; true; end
end
class Repo
  @store : Hash(Int32, String)
  def initialize(@store); end
  def get
    @store[1]
  end
end"#;
    let result = query(lib, "value = Repo.new({1 => \"a\"}).get\nval¦ue", "hover");
    assert_eq!(result["contents"]["value"], "value : Bool");
}

#[test]
fn commented_generic_declarations_bind_all_parameters() {
    let lib =
        "class Catalog(\n  Item, # element\n  Key\n)\n  def value(x : Item) : Item; x; end\nend";
    let result = query(
        lib,
        "value = Catalog(Int32, String).new.value(1)\nval¦ue",
        "hover",
    );
    assert_eq!(result["contents"]["value"], "value : Int32");
}

#[test]
fn an_assignment_through_a_method_has_that_methods_result() {
    let lib = "class Store
  def []=(key : Symbol, value : Int32)
    \"stored\"
  end
  def limit=(value : Int32)
    'c'
  end
  def size=(@size : Int32)
  end
end";
    for (assignment, ty) in [
        ("store[:a] = 1", "String"),
        ("(store[:a] = 1)", "String"),
        ("store.limit = 1", "Char"),
        ("store.size = 1", "Int32"),
        // Without a known method, the assigned value is the best evidence.
        ("missing[:a] = 1", "Int32"),
    ] {
        let hover = query(
            lib,
            &format!("store = Store.new\nx = {assignment}\nx¦"),
            "hover",
        );
        assert_eq!(
            hover["contents"]["value"],
            format!("x : {ty}"),
            "{assignment}"
        );
    }
}

#[test]
fn indexed_generic_constructors_bind_the_outer_calls_arguments() {
    let lib = r#"struct Boxed(T)
  def initialize(@value : T); end
end
struct PairBox(K, V)
  def initialize(@key : K, @value : V); end
end
def box(value : T) forall T
  Boxed.new(value)
end
def pair(a : A, b : B) forall A, B
  PairBox.new(value: b, key: a)
end
def fixed(value : Int32)
  Boxed(Int32).new(value)
end"#;
    for (call, expected) in [
        ("box(1)", "Boxed(Int32)"),
        (r#"box("word")"#, "Boxed(String)"),
        (r#"pair(:key, "word")"#, "PairBox(Symbol, String)"),
        ("fixed(1)", "Boxed(Int32)"),
    ] {
        assert_eq!(
            query(lib, &format!("result = {call}\nres¦ult"), "hover")["contents"]["value"],
            format!("result : {expected}"),
            "{call}"
        );
    }
}

#[test]
fn indexed_generic_constructors_keep_uncertain_initializers_bare() {
    let lib = r#"class Boxed(T)
  def initialize(@value : T); end
end
class Tw(T)
  def initialize(@a : T, b : Int32); end
  def initialize(s : String, @a : T); end
end
class Tagged(T)
  def initialize(@a : T, b : Int32); end
  def initialize(@a : T, b : String); end
end
def make(v)
  Tw.new("a", v)
end
def tagged(v)
  Tagged.new(v, "s")
end
def guard(v)
  if v.is_a?(String)
    Boxed.new(v)
  else
    Boxed.new(1.5)
  end
end"#;
    for (call, expected) in [
        // Both initializers accept a string and an integer.
        ("make(1)", "Tw"),
        ("make('c')", "Tw(Char)"),
        ("tagged(1)", "Tagged(Int32)"),
        // The other branch never runs for this argument.
        ("guard(1)", "Boxed(Float64)"),
    ] {
        assert_eq!(
            query(lib, &format!("result = {call}\nres¦ult"), "hover")["contents"]["value"],
            format!("result : {expected}"),
            "{call}"
        );
    }
}

#[test]
fn hash_literals_specialize_both_keys_and_values_in_closed_methods() {
    let lib = r#"class Builder
  def index(key : K, value : V) forall K, V
    {key => value, "fixed" => 1}
  end
  def alias_index(value : T) forall T
    other = value
    {"item" => other}
  end
  def annotated(value : T) forall T
    {"item" => value} of String => Int32 | String
  end
end"#;
    for (call, expected) in [
        ("index(:key, true)", "Hash(String | Symbol, Bool | Int32)"),
        (r#"index("key", 1)"#, "Hash(String, Int32)"),
        (r#"alias_index("word")"#, "Hash(String, String)"),
        (r#"annotated("word")"#, "Hash(String, Int32 | String)"),
    ] {
        assert_eq!(
            query(
                lib,
                &format!("result = Builder.new.{call}\nres¦ult"),
                "hover"
            )["contents"]["value"],
            format!("result : {expected}"),
            "{call}"
        );
    }
}

#[test]
fn hash_literals_follow_captured_writes_and_yielded_values() {
    let lib = r#"def captured(x)
  y = x
  f = ->{ y = "s"; nil }
  f.call
  {1 => y}
end
def yielded
  {"a" => yield}
end
def rows(x)
  {"a" => [x]}
end
def list(x)
  [{x => 1}]
end
def nested(x)
  {"a" => {x => 'c'}}
end"#;
    for (call, expected) in [
        // The proc can write the variable before the hash reads it.
        ("captured(1)", "Hash(Int32, _)"),
        ("yielded { 1.5 }", "Hash(String, Float64)"),
        ("rows(1)", "Hash(String, Array(Int32))"),
        ("list(1)", "Array(Hash(Int32, Int32))"),
        ("nested(1)", "Hash(String, Hash(Int32, Char))"),
    ] {
        assert_eq!(
            query(lib, &format!("result = {call}\nres¦ult"), "hover")["contents"]["value"],
            format!("result : {expected}"),
            "{call}"
        );
    }
}

#[test]
fn array_return_summaries_keep_arguments_at_the_call_site() {
    let lib = r#"def build(x : T) forall T
  [x]
end
def mixed(x : T) forall T
  [x, 1]
end
def nested(x : T) forall T
  [[x]]
end
def restricted(x : Int32)
  [x]
end"#;
    for (expression, expected) in [
        ("build(\"ok\")", "Array(String)"),
        ("mixed(\"ok\")", "Array(Int32 | String)"),
        ("nested(1)", "Array(Array(Int32))"),
        ("restricted(1)", "Array(Int32)"),
    ] {
        for (dependency, inline) in [(lib, ""), ("", lib)] {
            let source = format!("{inline}\nresult = {expression}\nres¦ult");
            assert_eq!(
                query(dependency, &source, "hover")["contents"]["value"],
                format!("result : {expected}"),
                "{expression}, inline = {}",
                !inline.is_empty()
            );
        }
    }
}

#[test]
fn array_return_summaries_follow_writes_to_their_elements() {
    let lib = r#"def uncond(x)
  x = "s"
  [x]
end
def cond(x)
  x = "s" if x == 1
  [x]
end
def loop_write(x)
  while x == 1
    x = 'c'
  end
  [x]
end
def captured(x)
  f = ->{ x = "s"; nil }
  f.call
  [x]
end
def fields(x)
  x = "s"
  [{x, 1}]
end
def alias_of(x)
  y = x
  [y]
end
def yielded
  [yield]
end"#;
    for (call, expected) in [
        ("uncond(1)", "Array(String)"),
        ("cond(1)", "Array(Int32 | String)"),
        ("loop_write(1)", "Array(Char | Int32)"),
        // The proc can write the parameter before the array reads it.
        ("captured(1)", "Array(_)"),
        ("fields(1)", "Array({String, Int32})"),
        ("alias_of(1)", "Array(Int32)"),
        ("yielded { 1.5 }", "Array(Float64)"),
    ] {
        assert_eq!(
            query(lib, &format!("result = {call}\nres¦ult"), "hover")["contents"]["value"],
            format!("result : {expected}"),
            "{call}"
        );
    }
}

#[test]
fn returned_literals_keep_their_container_when_an_element_is_unresolved() {
    let lib = r#"class Holder
  def item
    'c'
  end
  def list
    [item, 1]
  end
end
def splat(x)
  [*[1], x]
end
def paren(x)
  [(x)]
end
def either(x)
  [x || "s"]
end
def pair(x)
  f = ->{ x = "s"; nil }
  f.call
  {x, {x, 1}, 'c'}
end"#;
    for (call, expected) in [
        ("Holder.new.list", "Array(Char | Int32)"),
        ("splat(1)", "Array(_)"),
        ("paren(1)", "Array(_)"),
        ("either(1)", "Array(_)"),
        // The proc can write the parameter before the tuple reads it.
        ("pair(1)", "{_, _, Char}"),
    ] {
        assert_eq!(
            query(lib, &format!("result = {call}\nres¦ult"), "hover")["contents"]["value"],
            format!("result : {expected}"),
            "{call}"
        );
    }
}
