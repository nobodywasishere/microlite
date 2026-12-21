use microlite::Server;
use serde_json::{Value, json};

const LIB: &str = r#"class Person
  def greet : String; "hello"; end
end
module Source
  class Row
    def id : Int32; 1; end
  end
  def self.scan(&block : Row, Hash(String, Row) ->) ; end
end
module Indexable(T)
  def each(& : T ->); end
end
class Array(T)
  include Indexable(T)
  def map(& : T -> U) forall U; end
end
module Enumerable(T)
  abstract def each(& : T ->)
end
class Hash(K, V)
  include Enumerable({K, V})
  def each(& : {K, V} ->); end
end
"#;

fn query(method: &str, marked: &str) -> Value {
    query_with(LIB, method, marked)
}

fn query_with(lib: &str, method: &str, marked: &str) -> Value {
    let mut server = Server::default();
    server.index_source("file:///lib.cr", Some(lib), None);
    let uri = "file:///client.cr";
    let text = format!("require \"./lib\"\n{marked}\n");
    let (before, after) = text.split_once('¦').unwrap();
    let pos = json!({
        "line": before.matches('\n').count(),
        "character": before.rsplit('\n').next().unwrap().encode_utf16().count()
    });
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"version":1,"text":format!("{before}{after}")
        }}}),
    );
    let reply = server
        .request(json!({"id":1, "method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":uri},"position":pos}
        }))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn hover(source: &str, expected: &str) {
    let value = query("hover", source);
    assert_eq!(value["contents"]["value"], expected, "{source}\n{value}");
}

#[test]
fn captured_blocks_preserve_their_output_type_across_calls_and_forwarding() {
    let lib = r#"def apply(value : T, &block : T -> U) forall T, U
  block.call(value)
end
def capture(&block : Int32 -> String)
  block
end
def pair(&)
  yield 1, "x"
end
def forward(&block : Int32, String -> String)
  pair(&block)
end
def ignore(&)
  yield 1
  false
end
def forward_ignored(&block : Int32 -> String)
  ignore(&block)
end
def discard(&block : Int32 ->)
  block.call(1)
end
def direct(&block : Int32 ->)
  yield 1
end
def wrong(&block : Int32 -> String)
  block.call
end"#;
    for (expr, ty) in [
        ("apply(42) { |x| :answer }", "Symbol"),
        ("apply(1) { |x| x }", "Int32"),
        ("apply(42) { missing }", "_"),
        ("capture { \"word\" }", "Proc(Int32, String)"),
        ("forward { |n, word| word }", "String"),
        ("forward_ignored { \"word\" }", "Bool"),
        ("discard { :unused }", "Nil"),
        ("direct { :value }", "Symbol"),
        ("wrong { \"x\" }", "_"),
    ] {
        let value = query_with(lib, "hover", &format!("v = {expr}\n¦v"));
        assert_eq!(value["contents"]["value"], format!("v : {ty}"), "{expr}");
    }
}

#[test]
fn declared_yields_resolve_in_the_defining_namespace_and_keep_lexical_bindings() {
    hover(
        "Source.scan do |row, table|\n  ro¦w\nend",
        "row : Source::Row",
    );
    hover(
        "Source.scan { |_, table| ta¦ble }",
        "table : Hash(String, Source::Row)",
    );
    let location = query("definition", "Source.scan { |row| row.i¦d }");
    assert_eq!(location[0]["uri"], "file:///lib.cr");
    assert_eq!(
        location[0]["range"]["start"],
        json!({"line":5,"character":8})
    );
    let items = query("completion", "Source.scan do |row|\n  row.¦\nend");
    assert!(
        items.as_array().unwrap().iter().any(|i| i["label"] == "id"),
        "{items}"
    );
    hover(
        "Source.scan { |row| [Person.new].each { |row| row.gr¦eet } }",
        "def greet : String",
    );
    hover(
        "Source.scan { |row| [Person.new].each { |user| row.i¦d } }",
        "def id : Int32",
    );
}

#[test]
fn generic_inputs_substitute_receiver_arguments_and_unpack_yielded_tuples() {
    for expr in [
        "Array(Person).new.each { |p| p.gr¦eet }",
        "def demo(rows : Array(Person))\n rows.map { |p| p.gr¦eet }\nend",
        "def demo(rows : Hash(String, Person))\n rows.each { |_, p| p.gr¦eet }\nend",
        "def demo(rows : Array(Hash(String, Person)))\n rows.each { |row| row.each { |k, p| p.gr¦eet } }\nend",
        "class Inbox(Entry)\n def read(& : Entry ->); end\nend\nInbox(Person).new.read { |p| p.gr¦eet }",
        "rows = [] of Person\nrows.each { |p| p.gr¦eet }",
        "rows = [Person.new, Person.new]\nrows.map { |p| p.gr¦eet }",
        "rows = {} of String => Person\nrows.each { |k, p| p.gr¦eet }",
        r#"{"person" => Person.new}.each { |k, p| p.gr¦eet }"#,
    ] {
        hover(expr, "def greet : String");
    }
    hover(
        "struct Int32\n def times(&block : self ->); end\nend\n3.times { |n| ¦n }",
        "n : Int32",
    );
    // Only one arm has a result. Report partial evidence without claiming
    // there is a valid target for the whole union.
    let partial = "[Person.new, true].each { |p| p.gr¦eet }";
    hover(partial, "greet : ~String");
    assert_eq!(query("definition", partial), json!([]));
    for expr in [
        "def demo(rows : Array)\n rows.each { |p| p.gr¦eet }\nend",
        "Array(Person).new.each { |_, p| p.gr¦eet }",
    ] {
        assert!(query("hover", expr).is_null(), "{expr}");
    }
}

#[test]
fn overloads_must_agree_after_argument_and_block_matching() {
    let defs = "def load(x : String, & : Person ->); end\ndef load(x : Char, & : Int32 ->); end\ndef load(x : String); end\n";
    hover(
        &format!("{defs}load(\"id\") {{ |person| p¦erson }}"),
        "person : Person",
    );
    hover(&format!("{defs}load('i') {{ |n| ¦n }}"), "n : Int32");
    hover(
        &format!("{defs}load(unknown) {{ |record| rec¦ord }}"),
        "record : _",
    );
}

#[test]
fn untyped_builders_follow_the_yield_instead_of_a_nested_constant() {
    for owner in ["String", "JSON", "Other"] {
        let lib = format!(
            r#"class {owner}
  class Builder
    def self.open(&)
      writer = new
      yield writer
    end
  end
  def self.build(&)
    Builder.open {{ |writer| yield writer }}
  end
  def self.build(flag : Bool, &)
    yield 42
  end
end"#
        );
        for (args, ty) in [
            ("", format!("{owner}::Builder")),
            ("(true)", "Int32".into()),
        ] {
            let call = format!("{owner}.build{args} {{ |writer| wr¦iter }}");
            let hover = query_with(&lib, "hover", &call);
            assert_eq!(
                hover["contents"]["value"],
                format!("writer : {ty}"),
                "{call}"
            );
        }
    }
    hover(
        "class String; class Builder; end; def self.build(&); end; end\nString.build { |u| ¦u }",
        "u : _",
    );
}

#[test]
fn a_single_block_parameter_keeps_the_instantiated_tuple() {
    hover(
        "def f(h : Hash(String, Person))\n h.each { |pair| pa¦ir }\nend",
        "pair : {String, Person}",
    );
    hover(
        "def f(h : Hash(String, Array(Person)))\n h.each { |pair| pa¦ir }\nend",
        "pair : {String, Array(Person)}",
    );
}

#[test]
fn method_variables_in_yields_come_from_the_mapped_arguments() {
    let library = r#"class U
  def greet : Bool; false; end
end
class Array(T)
  def each_with_object(obj : U, & : T, U ->) : U forall U; end
  def combine(a : U, b : U, & : U ->) forall U; end
end
xs = [1, 2]
"#;
    hover(
        &format!("{library}xs.each_with_object(Person.new) {{ |_, obj| obj.gr¦eet }}"),
        "def greet : String",
    );
    hover(
        &format!("{library}xs.each_with_object(obj: \"hi\") {{ |_, obj| o¦bj }}"),
        "obj : String",
    );
    let source = format!("{library}xs.combine(Person.new, false) {{ |p| p.gr¦eet }}");
    assert!(query("hover", &source).is_null(), "{source}");
    // Missing evidence preserves a possible type, while a concrete conflict
    // rules out that instantiation entirely.
    for args in ["Person.new, unknown", "unknown, Person.new"] {
        hover(
            &format!("{library}xs.combine({args}) {{ |p| ¦p }}"),
            "p : ~Person",
        );
        hover(
            &format!("{library}xs.combine({args}) {{ |p| p.gr¦eet }}"),
            "def greet : String",
        );
    }
}

#[test]
fn shorthand_navigation_starts_at_the_first_yield_and_follows_chained_readers() {
    let prefix = "class Person\n getter row : Source::Row\n private def secret; end\nend\ndef greet : Bool; false; end\nrows = [Person.new]\n";
    for expr in ["rows.map(&.gr¦eet)", "rows.each &.gr¦eet"] {
        let source = format!("{prefix}{expr}");
        hover(&source, "def greet : String");
        let result = query("definition", &source);
        assert_eq!(result.as_array().unwrap().len(), 1);
        assert_eq!(result[0]["uri"], "file:///lib.cr");
        assert_eq!(result[0]["range"]["start"]["line"], 1);
    }
    hover(&format!("{prefix}rows.map(&.row.i¦d)"), "def id : Int32");
    hover("Source.scan(&.i¦d)", "def id : Int32");
    for expr in [
        "rows.map(&.se¦cret)",
        "rows.map(&.unknown.gr¦eet)",
        "unknown.map(&.gr¦eet)",
    ] {
        assert_eq!(query("definition", &format!("{prefix}{expr}")), json!([]));
    }
}

#[test]
fn untyped_yields_follow_receivers_literals_fields_and_named_call_arguments() {
    let defs = "class Person\n getter count : Int32\n def pass(&); yield self; end\n def data(label, &); yield label, @count; end\nend\n";
    hover(
        &format!("{defs}Person.new.pass {{ |p| p.gr¦eet }}"),
        "def greet : String",
    );
    hover(
        &format!("{defs}Person.new.pass(&.gr¦eet)"),
        "def greet : String",
    );
    hover(
        &format!("{defs}Person.new.data(label: \"hey\") {{ |v, n| ¦v }}"),
        "v : String",
    );
    hover(
        &format!("{defs}Person.new.data(:hi) {{ |v, n| ¦n }}"),
        "n : Int32",
    );
    hover(
        "def twice; yield 1; yield \"two\"; end\ntwice { |value| va¦lue }",
        "value : Int32 | String",
    );
    hover(
        "def twice; yield 1; yield unknown; end\ntwice { |value| va¦lue }",
        "value : ~Int32",
    );
}

#[test]
fn a_non_yielding_overload_does_not_add_an_unknown_block_input() {
    let defs = "class Person\n def pass(&); yield self; end\nend\nstruct Nil\n def pass(&block); self; end\nend\ndef read(p : Person?)\n";
    hover(
        &format!("{defs}p.pass {{ |item| ite¦m }}\nend"),
        "item : Person",
    );
    hover(
        &format!("{defs}p.pass(&.gr¦eet)\nend"),
        "def greet : String",
    );
    let unknown = defs.replace(
        "def pass(&block); self",
        "def pass(&block); block.call(missing)",
    );
    hover(
        &format!("{unknown}p.pass {{ |item| ite¦m }}\nend"),
        "item : ~Person",
    );
}

#[test]
fn inferred_yield_specializes_the_class_method_call_without_changing_its_signature() {
    let source = "class Person\n def pass(&); yield self; end\n def show\n pass { |obj| self.class.fo¦rmat(obj) }\n end\n def self.format(row)\n row\n end\nend";
    hover(source, "def self.format(row) : Person");
    let body = source.replace('¦', "").replace("\n row\n", "\n ro¦w\n");
    hover(&body, "row : _");
}

#[test]
fn a_yielded_local_constructor_drives_navigation_from_a_closed_library() {
    let lib = r#"module Feed
  class Reader
    def initialize(*, strict : Bool = false); end
    def self.new(*, strict : Bool = false, &); new(strict: strict).tap { |r| yield r }; end
    def read : String; ""; end
  end
  def self.open(*, strict : Bool = false, &)
    file = Reader.new(strict: strict)
    yield file
    file = nil
  end
end"#;
    for src in [
        "Feed.open { |file| file.re¦ad }",
        "Feed.open(strict: true, &.re¦ad)",
    ] {
        let got = query_with(lib, "definition", src);
        assert_eq!(got[0]["uri"], "file:///lib.cr", "{src}: {got}");
        assert_eq!(got[0]["range"]["start"], json!({"line":4,"character":8}));
    }
    let items = query_with(lib, "completion", "Feed.open do |file|\n file.¦\nend");
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|it| it["label"] == "read"),
        "{items}"
    );
}

#[test]
fn yielded_variables_use_the_assignments_reaching_each_site() {
    for (body, expected) in [
        ("item = 1; yield item; item = :late", "Int32"),
        (
            "item = 1; yield item; item = \"x\"; yield item; item = :late",
            "Int32 | String",
        ),
        (
            "item = 1; if flag; item = :ok; else; yield item; end",
            "Int32",
        ),
        (
            "if flag; item = :ok; yield item; else; item = true; end",
            "Symbol",
        ),
        ("item = 1; item = :ok if flag; yield item", "Int32 | Symbol"),
        ("item = 1 if flag; yield item", "Int32?"),
        ("item = flag ? 1 : missing; yield item", "~Int32"),
        ("item = 1; item = missing if flag; yield item", "~Int32"),
        (
            "item = 1; if flag; item = :no; return; end; yield item",
            "Int32",
        ),
        ("flag = :ok if flag; yield flag", "Bool | Symbol"),
        ("flag = 1; copy = flag; flag = :later; yield copy", "Int32"),
        ("copy = flag; yield copy", "Bool"),
        (
            "item = 1; items.each { |item| item = :inner }; yield item",
            "Int32",
        ),
        (
            "item = 1; items.each { item = :inner }; yield item",
            "Int32 | Symbol",
        ),
        (
            "item = 1; items.each { |item| yield item }; yield item",
            "~Int32",
        ),
        ("item = 1; yield item; item += 1; yield item", "~Int32"),
        (
            "item = 1; yield item; return; item = true; yield item",
            "Int32",
        ),
    ] {
        let lib = format!("def visit(flag, &); {body}; end");
        let hover = query_with(&lib, "hover", "visit(true) { |value| va¦lue }");
        assert_eq!(
            hover["contents"]["value"],
            format!("value : {expected}"),
            "{body}\n{hover}"
        );
    }
}

#[test]
fn assigned_tuple_inputs_keep_named_arguments_and_field_types_in_their_own_slots() {
    let lib = r#"class Box(T)
  @item : T
  def visit(*, count, &)
    copy = @item
    slots = {copy, count}
    yield slots
  end
end"#;
    for (name, ty) in [("item", "String"), ("n", "Int32")] {
        let src = format!("Box(String).new.visit(count: 1) {{ |item, n| ¦{name} }}");
        let hover = query_with(lib, "hover", &src);
        assert_eq!(
            hover["contents"]["value"],
            format!("{name} : {ty}"),
            "{src}"
        );
    }
}

#[test]
fn unknown_branch_and_budget_limits_do_not_discard_independent_yield_sites() {
    for body in [
        "item = yield 1; yield item".to_owned(),
        "yield 1; item = 0; ".to_owned() + &"item = item; ".repeat(140) + "yield item",
        "yield 1; item = 0; while flag; item = item; yield item; end".to_owned(),
    ] {
        let lib = format!("def visit(&); {body}; end");
        let hover = query_with(&lib, "hover", "visit { |value| va¦lue }");
        assert_eq!(hover["contents"]["value"], "value : ~Int32", "{body}");
    }
}

const FORWARD: &str = r#"module Shop
  class Page
    def title : String; ""; end
  end
  class Catalog
    def browse(key : Int32, &f : Page ->); end
    def browse(key : String, &f : Page ->); end
    def browse(key : String); end
  end
  class Base
    def review(feed : Catalog, key, *rest); end
    macro pass(*args, **opts, &work)
      feed.browse({{ args.splat(", ") }}{{ opts.double_splat }}) {{ work }}
    end
  end
end"#;

#[test]
fn a_whole_block_forwarded_by_an_inherited_macro_uses_the_callers_receiver() {
    let code = |params: &str, expr: &str| {
        format!(
            "class Read < Shop::Base\n def review({params})\n  pass(key) do |item|\n   {expr}\n  end\n end\nend"
        )
    };
    for (params, expected) in [
        ("feed : Shop::Catalog, key", "item : Shop::Page"),
        ("feed, key, optional", "item : ~Shop::Page"),
    ] {
        let hint = query_with(FORWARD, "hover", &code(params, "it¦em"));
        assert_eq!(hint["contents"]["value"], expected, "{params}: {hint}");
        let def = query_with(FORWARD, "definition", &code(params, "item.tit¦le"));
        assert_eq!(def[0]["uri"], "file:///lib.cr", "{params}: {def}");
        assert_eq!(def[0]["range"]["start"], json!({"line":2,"character":8}));
    }
    for params in ["other, key", "key, feed", "feed : String, key"] {
        assert_eq!(
            query_with(FORWARD, "hover", &code(params, "it¦em"))["contents"]["value"],
            "item : _",
            "{params}"
        );
    }
}

#[test]
fn forwarded_block_inputs_require_a_literal_call_and_agreeing_restrictions() {
    let call = "class Read < Shop::Base\n def show(feed : Shop::Catalog)\n pass(1) { |row| ro¦w }\n end\nend";
    for lib in [
        FORWARD.replace("key : String, &f : Page", "key : String, &f : String"),
        FORWARD.replace("feed.browse(", "{{ args.first }}.browse("),
        FORWARD.replace("feed.browse(", "feed.{{ args.first }}("),
        FORWARD.replace("{{ work }}", "{{ work.body }}"),
        FORWARD.replace("{{ work }}", "{{ work }}\n feed.browse(1) {{ work }}"),
    ] {
        assert_eq!(
            query_with(&lib, "hover", call)["contents"]["value"],
            "row : _",
            "{lib}"
        );
    }
}

#[test]
fn inherited_parameter_evidence_requires_a_compatible_unambiguous_signature() {
    let lib = r#"class Parent
  def handle(port : String, tag : Int32); end
  def handle(port : Symbol, tag : Bool); end
  def handle(port : Float64); end
end"#;
    let code =
        |params: &str| format!("class Child < Parent\n def handle({params})\n po¦rt\n end\nend");
    let item = query_with(lib, "hover", &code("port, tag : Int32"));
    assert_eq!(item["contents"]["value"], "port : ~String");
    for params in ["port, tag", "port, tag : Char", "port, tag, other"] {
        assert_eq!(
            query_with(lib, "hover", &code(params))["contents"]["value"],
            "port : _",
            "{params}"
        );
    }
}

#[test]
fn literal_forwarding_resolves_class_methods_and_typed_caller_locals() {
    let lib = r#"class Feed
  def self.read(& : String ->); end
  def read(& : Char ->); end
end
macro via_type(&block)
  Feed.read {{ block }}
end
macro via_local(&block)
  reader.read {{ block }}
end"#;
    for (src, expected) in [
        ("via_type { |item| it¦em }", "item : String"),
        (
            "reader = Feed.new\nvia_local { |item| it¦em }",
            "item : Char",
        ),
    ] {
        assert_eq!(
            query_with(lib, "hover", src)["contents"]["value"],
            expected,
            "{src}"
        );
    }
}

const FILTERED: &str = r#"module Shop
  class Product
    def listed? : Bool; true; end
    def price : Int32; 5; end
  end
  module Query(T)
    def convert(& : T -> U) : Array(U) forall U; end
    def choose : Symbol; :none; end
    def choose(limit : Int32, & : T ->) : Bool; false; end
    def choose(& : T ->)
      picked = [] of T
      each { |item| picked << item if yield item }
      picked
    end
  end
  module Products
    getter products = [] of Product

    def listed
      products.choose(&.listed?)
    end

    def filtered(items)
      items.choose { |item| item.listed? }
    end
  end
  class Store
    include Products
  end
end
class Array(T)
  include Shop::Query(T)
  def each(& : T ->); end
end"#;

#[test]
fn block_only_calls_keep_the_yielded_element_type_across_closed_file_wrappers() {
    for collection in ["store.listed", "store.filtered(store.products)"] {
        let src = format!(
            "def preview(store : Shop::Store)\n {collection}.each do |product|\n  product.pr¦ice\n end\nend"
        );
        let target = query_with(FILTERED, "definition", &src);
        assert_eq!(target[0]["uri"], "file:///lib.cr", "{src}: {target}");
        assert_eq!(target[0]["range"]["start"], json!({"line":3,"character":8}));
        let hover = query_with(
            FILTERED,
            "hover",
            &src.replace("product.pr¦ice", "pro¦duct"),
        );
        assert_eq!(
            hover["contents"]["value"], "product : Shop::Product",
            "{src}"
        );
    }
}

#[test]
fn closed_file_block_calls_do_not_borrow_other_overloads_or_ignore_break() {
    for (expression, expected) in [
        ("products.choose", "result : Symbol"),
        (
            "products.choose { |item| item.listed? }",
            "result : Array(Shop::Product)",
        ),
        (
            "@products.choose(&.listed?)",
            "result : Array(Shop::Product)",
        ),
        ("products.choose(3, &.listed?)", "result : _"),
        ("products.choose(limit: 1, &.listed?)", "result : _"),
        ("products.choose { break 1 }", "result : _"),
        ("products.convert(&.price)", "result : _"),
    ] {
        let lib = FILTERED.replace("products.choose(&.listed?)", expression);
        let value = query_with(&lib, "hover", "result = Shop::Store.new.listed\nres¦ult");
        assert_eq!(
            value["contents"]["value"], expected,
            "{expression}: {value}"
        );
    }
}

#[test]
fn blocks_on_shorthand_calls_bind_the_inner_yielded_values() {
    let defs = "class Object\n  def try(&); yield self; end\nend\nstruct Nil\n  def try(&block); self; end\nend\n";
    for body in [
        "items.try &.each do |item|\n  item.gr¦eet\nend",
        "items.try(&.each { |item| item.gr¦eet })",
    ] {
        let source = format!("{defs}def read(items : Array(Person)?)\n{body}\nend");
        hover(&source, "def greet : String");
        let target = query("definition", &source);
        assert_eq!(target[0]["uri"], "file:///lib.cr");
        assert_eq!(target[0]["range"]["start"]["line"], 1);
    }
    let source = format!(
        "{defs}def read(items : Hash(String, Array(Person))?)\n items.try &.each do |key, list|\n   li¦st\n end\nend"
    );
    hover(&source, "list : Array(Person)");
    let source = format!("{defs}unknown.try &.each do |item|\n item.gr¦eet\nend");
    assert_eq!(query("definition", &source), json!([]));
}

#[test]
fn a_yielded_splat_is_one_tuple_of_the_arguments_in_its_slot() {
    let lib = format!(
        r#"{LIB}
def gather(head, *values, tag : String, &)
  copy = values
  yield copy
end
def grouped(head, *tail)
  yield {{head, tail}}
end
def packed(*items)
  items
end"#
    );
    for (code, expected) in [
        (
            r#"gather(0, Person.new, "hi", tag: "ok") { |pair| pa¦ir }"#,
            "pair : {Person, String}",
        ),
        (
            r#"gather(0, Person.new, missing, 3, tag: "ok") { |p, _, i| p.gr¦eet }"#,
            "def greet : String",
        ),
        (
            r#"gather(0, Person.new, missing, 3, tag: "ok") { |row| ro¦w }"#,
            "row : {Person, _, Int32}",
        ),
        (r#"gather(0, tag: "ok") { |row| ro¦w }"#, "row : {}"),
        (
            "grouped(1, Person.new, true) { |n, rest| re¦st }",
            "rest : {Person, Bool}",
        ),
        ("tuple = packed(1, true)\ntu¦ple", "tuple : {Int32, Bool}"),
        (
            r#"gather(0, *unknown, tag: "ok") { |row| ro¦w }"#,
            "row : _",
        ),
        ("gather(0, 1) { |row| ro¦w }", "row : _"),
        ("grouped(0, *unknown) { |n, rest| re¦st }", "rest : _"),
    ] {
        let hint = query_with(&lib, "hover", code);
        assert_eq!(hint["contents"]["value"], expected, "{code}: {hint}");
    }
}

#[test]
fn zip_preserves_each_iterables_element_type_and_only_pads_secondary_slots() {
    let lib = format!(
        r#"{LIB}
module Iterable(T); end
module Iterator(T); end
module Indexable(T)
  include Enumerable(T)
end
struct Tuple
  include Indexable(Union(*T))
end
struct Stream(V)
  include Iterable(V)
end
class Cursor(V)
  include Iterator(V)
end
module Enumerable(T)
  def zip(*others : Indexable | Iterable | Iterator, &)
    Enumerable.zip(self, others) do |elems|
      yield elems
    end
  end
  def zip?(*others : Indexable | Iterable | Iterator, &)
    Enumerable.zip?(self, others) do |elems|
      yield elems
    end
  end
end"#
    );
    for (expr, expected) in [
        ("xs.zip(ys) { |person, row| per¦son }", "person : Person"),
        ("xs.zip(ys) { |person, row| ro¦w }", "row : Source::Row"),
        (
            "xs.zip(ys, stream, cursor) { |tuple| tu¦ple }",
            "tuple : {Person, Source::Row, Int32, Bool}",
        ),
        (
            "xs.zip?(ys, stream, cursor) { |tuple| tu¦ple }",
            "tuple : {Person, Source::Row?, Int32?, Bool?}",
        ),
        ("xs.zip?(ys) { |person, row| ro¦w }", "row : Source::Row?"),
        (
            "xs.zip(unknown, ys) { |tuple| tu¦ple }",
            "tuple : {Person, _, Source::Row}",
        ),
        ("xs.zip({1, true}) { |x, y| ¦y }", "y : Bool | Int32"),
        ("xs.zip(mixed) { |x, y| ¦y }", "y : Int32 | String"),
        ("xs.zip(ys) { |p, row| p.gr¦eet }", "def greet : String"),
    ] {
        let code = format!(
            "def run(xs : Array(Person), ys : Array(Source::Row), stream : Stream(Int32), cursor : Cursor(Bool), mixed : Array(Int32) | Stream(String))\n  {expr}\nend"
        );
        let hint = query_with(&lib, "hover", &code);
        assert_eq!(hint["contents"]["value"], expected, "{code}: {hint}");
    }
    let target = query_with(
        &lib,
        "definition",
        "[Person.new].zip([Source::Row.new]) do |p, row|\n  row.i¦d\nend",
    );
    assert_eq!(
        target[0]["range"]["start"],
        json!({"line":5,"character":8}),
        "{target}"
    );
    let user = "class MyList\n  def zip(*args, &); yield true; end\nend\nMyList.new.zip([Person.new]) { |row| ro¦w }";
    let hint = query_with(&lib, "hover", user);
    assert_eq!(hint["contents"]["value"], "row : Bool", "{hint}");
    let unknown = query_with(&lib, "hover", "[Person.new].zip(*others) { |p, row| ro¦w }");
    assert_eq!(unknown["contents"]["value"], "row : _", "{unknown}");
}

#[test]
fn splatted_yields_expand_in_place_before_binding_the_block() {
    let lib = format!(
        r#"{LIB}
def forward(*args, &)
  yield *args
end
def wrap(head, *args, &)
  yield head, *args, true
end
def both(a, b, &)
  yield *a, *b
end
def branch(&)
  tup = {{1, 'a'}}
  yield *tup
  yield true, nil
end"#
    );
    for (code, expected) in [
        (
            "forward(Person.new, 2) { |p| p.gr¦eet }",
            "def greet : String",
        ),
        ("forward(Person.new, 2) { |p, i| ¦i }", "i : Int32"),
        ("forward({Person.new, 2}) { |p, i| ¦i }", "i : Int32"),
        (
            "wrap('a', Person.new, 2) { |x, p, i, ok| p.gr¦eet }",
            "def greet : String",
        ),
        (
            "wrap('a', Person.new, 2) { |x, p, i, ok| o¦k }",
            "ok : Bool",
        ),
        ("wrap('a') { |x, ok| o¦k }", "ok : Bool"),
        ("wrap('a', missing, 2) { |x, p, i, ok| ¦i }", "i : Int32"),
        (
            "both({1, 'a'}, {Person.new, true}) { |i, c, p, ok| ¦p }",
            "p : Person",
        ),
        ("both({1, 'a'}, unresolved) { |i, c| ¦c }", "c : Char"),
        ("branch { |x, y| ¦x }", "x : Bool | Int32"),
        ("branch { |x, y| ¦y }", "y : Char?"),
        ("forward(*unknown) { |x| ¦x }", "x : _"),
        ("both([1, 2], {true, false}) { |x, y| ¦x }", "x : _"),
        ("wrap(0) { |x, y, z| ¦z }", "z : _"),
    ] {
        let hint = query_with(&lib, "hover", code);
        assert_eq!(hint["contents"]["value"], expected, "{code}: {hint}");
    }
}

#[test]
fn zip_arrays_use_the_same_tuple_as_the_block_overload() {
    let lib = format!(
        r#"{LIB}
class Array(T)
  def initialize(capacity : Int32); end
end
module Indexable(T)
  include Enumerable(T)
end
module Enumerable(T)
  def zip(*others : Indexable | Iterable | Iterator)
    pairs = Array(typeof(zip(*others) {{ |e| break e }}.not_nil!)).new(0)
    zip(*others) {{ |e| pairs << e }}
    pairs
  end
  def zip?(*others : Indexable | Iterable | Iterator)
    pairs = Array(typeof(zip?(*others) {{ |e| break e }}.not_nil!)).new(0)
    zip?(*others) {{ |e| pairs << e }}
    pairs
  end
  def zip(*others : Indexable | Iterable | Iterator, &); yield missing; end
  def zip?(*others : Indexable | Iterable | Iterator, &); yield missing; end
end"#
    );
    for (call, expected) in [
        ("zip([true], [1])", "rows : Array({Person, Bool, Int32})"),
        ("zip?([true], [1])", "rows : Array({Person, Bool?, Int32?})"),
        ("zip(missing, [1])", "rows : Array({Person, _, Int32})"),
        ("zip", "rows : Array({Person})"),
    ] {
        let code = format!("rows = [Person.new].{call}\nro¦ws");
        let hint = query_with(&lib, "hover", &code);
        assert_eq!(hint["contents"]["value"], expected, "{code}: {hint}");
    }
    let target = query_with(
        &lib,
        "definition",
        "[Person.new].zip([Source::Row.new]).each { |p, row| row.i¦d }",
    );
    assert_eq!(
        target[0]["range"]["start"],
        json!({"line":5,"character":8}),
        "{target}"
    );
    let custom = "class UserList\n  def zip(*args) : String; \"\"; end\nend\nrows = UserList.new.zip([true])\nro¦ws";
    let hint = query_with(&lib, "hover", custom);
    assert_eq!(hint["contents"]["value"], "rows : String", "{hint}");
    let unknown = query_with(&lib, "hover", "rows = [Person.new].zip(*others)\nro¦ws");
    assert_eq!(unknown["contents"]["value"], "rows : _", "{unknown}");
}

#[test]
fn captured_method_parameters_keep_inherited_evidence_through_untyped_overrides() {
    let lib = r#"class Output
  def separator; end
end
class Root
  def render(output : Output); end
end
class Middle < Root
  def render(output); end
end
class OtherOutput
  def separator; end
end"#;
    for intermediate in ["output", "output : _"] {
        let lib = lib.replace("render(output)", &format!("render({intermediate})"));
        for n in [0, 65] {
            let code = format!(
                "class Leaf < Middle\n  def render(output)\n    wrap {{ output.sep¦arator }}\n  end\nend\n{}",
                "unrelated.render(true)\n".repeat(n)
            );
            let target = query_with(&lib, "definition", &code);
            assert_eq!(
                target[0]["range"]["start"],
                json!({"line":1,"character":6}),
                "{target}: {lib}, {n}"
            );
            let hint = query_with(&lib, "hover", &code.replace("output.sep¦arator", "ou¦tput"));
            assert_eq!(
                hint["contents"]["value"], "output : ~Output",
                "{hint}: {lib}, {n}"
            );
            let conflicting = lib.replace(
                &format!("render({intermediate})"),
                "render(output : String)",
            );
            assert_eq!(query_with(&conflicting, "definition", &code), json!([]));
        }
    }
}

#[test]
fn a_factory_yields_the_object_received_by_an_inner_block() {
    let lib = r#"class Object
  def configure(&)
    yield self
    self
  end
end
class Settings
  def initialize(*, @verbose : Bool = false); end
  def self.new(*, verbose : Bool = false, &)
    new(verbose: verbose).configure { |instance| yield instance }
  end
  def enable(feature : String); end
end"#;
    let call = r#"Settings.new do |opts|
  opts.ena¦ble("night")
end"#;
    let target = query_with(lib, "definition", call);
    assert_eq!(
        target[0]["range"]["start"],
        json!({"line":11,"character":6}),
        "{target}"
    );
    let hint = query_with(lib, "hover", "Settings.new(verbose: true) { |opts| op¦ts }");
    assert_eq!(hint["contents"]["value"], "opts : Settings", "{hint}");
    let custom = lib.replace("yield self", "yield true");
    let hint = query_with(&custom, "hover", "Settings.new { |opts| op¦ts }");
    assert_eq!(hint["contents"]["value"], "opts : Bool", "{hint}");
    assert_eq!(query_with(&custom, "definition", call), json!([]));
}

#[test]
fn nested_yields_project_only_the_inner_methods_block_parameters() {
    let lib = format!(
        r#"{LIB}
def through(items, elem, &)
  items.each {{ |elem| yield elem }}
end
def traverse(map, &)
  map.each {{ |key, item| yield item, key }}
end
class Cycle
  def stream(&)
    self.stream {{ |item| yield item }}
  end
end
def convert(raw, &)
  yield raw.as(Person)
end
def maybe(raw, &)
  yield raw.as?(Person)
end"#
    );
    for (code, expected) in [
        (
            "through([Person.new], true) { |x| x.gr¦eet }",
            "def greet : String",
        ),
        ("through([1], false) { |x| ¦x }", "x : Int32"),
        (
            r#"traverse({"key" => Person.new}) { |x, key| ¦x }"#,
            "x : Person",
        ),
        (
            r#"traverse({"key" => Person.new}) { |x, key| ke¦y }"#,
            "key : String",
        ),
        ("convert(raw) { |person| per¦son }", "person : Person"),
        ("maybe(raw) { |person| per¦son }", "person : Person?"),
        ("Cycle.new.stream { |x| ¦x }", "x : _"),
        ("through(unknown, true) { |x| ¦x }", "x : _"),
    ] {
        let hint = query_with(&lib, "hover", code);
        assert_eq!(hint["contents"]["value"], expected, "{code}: {hint}");
    }
    let changed = lib.replace("yield elem", "elem = changed; yield elem");
    let hint = query_with(&changed, "hover", "through([Person.new], true) { |x| ¦x }");
    assert_eq!(hint["contents"]["value"], "x : _", "{hint}");
}

#[test]
fn forwarding_a_block_preserves_the_inner_calls_argument_shape() {
    let lib = r#"
class Source
  def read(code, *, fallback, &)
    yield 1
  end
  def read(code, &)
    yield "plain"
  end
  def read(*, error, &)
    yield false
  end
end
class Reader
  private DEFAULT = Source.new
  def self.forward(&)
    DEFAULT.read(2, fallback: nil) { |result| yield result }
  end
  def self.splat(*args, &)
    DEFAULT.read(*args) { |result| yield result }
  end
end"#;
    for (send, ty) in [
        ("read(2, fallback: nil)", "Int32"),
        ("read(2)", "String"),
        ("read(error: nil)", "Bool"),
        ("read(bogus: true)", "_"),
    ] {
        let code = lib.replace("read(2, fallback: nil)", send);
        let hint = query_with(&code, "hover", "Reader.forward { |v| ¦v }");
        assert_eq!(
            hint["contents"]["value"],
            format!("v : {ty}"),
            "{send}: {hint}"
        );
    }
    let hint = query_with(lib, "hover", "Reader.splat(3) { |v| ¦v }");
    assert_eq!(hint["contents"]["value"], "v : _");
}

#[test]
fn forwarded_yields_distinguish_type_receivers_from_value_constants() {
    let lib = r#"module Lib
  class Source
    def self.read(&); yield 1; end
    def read(&); yield "value"; end
  end
  class Reader
    DEFAULT = Source.new
    def self.forward(&)
      Source.read { |item| yield item }
    end
  end
end"#;
    for (recv, ty) in [
        ("Source", "Int32"),
        ("::Lib::Source", "Int32"),
        ("DEFAULT", "String"),
        ("Missing", "_"),
    ] {
        let code = lib.replace("Source.read", &format!("{recv}.read"));
        let hint = query_with(&code, "hover", "Lib::Reader.forward { |v| ¦v }");
        assert_eq!(
            hint["contents"]["value"],
            format!("v : {ty}"),
            "{recv}: {hint}"
        );
    }
}

#[test]
fn block_input_annotations_are_not_distinct_call_signatures() {
    let lib = r#"module Source(T)
  def visit(& : T ->) : Int32; 1; end
  def visit(key : String, & : T ->) : Symbol; :alt; end
  def visit; false; end
end
class Folder
  include Source(String)
  def visit(& : String ->) : String; "ok"; end
end"#;
    for (call, line, ty) in [
        ("vi¦sit { |x| x }", 7, "String"),
        ("vi¦sit(\"x\") { |x| x }", 2, "Symbol"),
        ("vi¦sit", 3, "Bool"),
    ] {
        let usage = format!("result = Folder.new.{call}");
        let targets = query_with(lib, "definition", &usage);
        assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
        assert_eq!(targets[0]["range"]["start"]["line"], line);
        let hover = query_with(
            lib,
            "hover",
            &format!("{}\nres¦ult", usage.replace('¦', "")),
        );
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {ty}"),
            "{hover}"
        );
    }
}

#[test]
fn an_overridden_block_contract_can_still_supply_the_return_type() {
    let lib = r#"module Source(T)
  def transform(& : T -> U) : Array(U) forall U; end
end
class Sequence(T)
  include Source(T)
  def transform(& : T -> _)
    Array.new(size) { |i| yield @elements[i] }
  end
end"#;
    let usage =
        "def build(values : Sequence(String))\n  result = values.trans¦form { |item| 1 }\nend";
    let targets = query_with(lib, "definition", usage);
    assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
    assert_eq!(targets[0]["range"]["start"]["line"], 5);
    let hover = query_with(
        lib,
        "hover",
        &usage
            .replace("trans¦form", "transform")
            .replace("\nend", "\n  res¦ult\nend"),
    );
    assert_eq!(
        hover["contents"]["value"], "result : Array(Int32)",
        "{hover}"
    );
}

#[test]
fn implicit_yields_and_captured_blocks_both_override_a_block_contract() {
    for implementation in [
        "def visit; yield 1; end",
        "def visit(&callback : Int32 ->); callback.call(1); end",
    ] {
        let lib = format!(
            "class Parent\n def visit(& : String ->); end\n def visit; end\nend\nclass Child < Parent\n {implementation}\nend"
        );
        for (call, line) in [("vi¦sit { |item| item }", 5), ("vi¦sit", 2)] {
            let targets = query_with(&lib, "definition", &format!("Child.new.{call}"));
            assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
            assert_eq!(targets[0]["range"]["start"]["line"], line, "{targets}");
        }
    }
}

#[test]
fn closed_array_typeof_uses_the_callers_block_and_the_library_helper() {
    let lib = r#"
module Enumerable(T)
  def flat_map(& : T -> _)
    ary = [] of typeof(flat_map_type(yield Enumerable.element_type(self)))
    each do |e|
      case v = yield e
      when Array, Iterator
        ary.concat(v)
      else
        ary.push(v)
      end
    end
    ary
  end
  private def flat_map_type(elem)
    case elem
    when Array, Iterator
      elem.first
    else
      elem
    end
  end
  def first : T; end
end
module Iterator(T)
  include Enumerable(T)
end
class Array(T)
  include Enumerable(T)
end
class CorpusTest; end
class CorpusFile
  def tests
    corpus_tests = [] of CorpusTest
    corpus_tests
  end
end
def files : Array(String); end
def numbers : Iterator(Int32); end
def wrap(value)
  [] of typeof(value, 1)
end
def collect(& : String -> _)
  [] of typeof((yield "text"))
end
"#;
    for (expr, expected) in [
        ("wrap(true)", "Array(Bool | Int32)"),
        ("collect { |s| s }", "Array(String)"),
        ("collect { missing }", "Array(_)"),
        ("files.flat_map { numbers }", "Array(Int32)"),
        (
            "files.flat_map { |file| CorpusFile.new(file).tests }",
            "Array(CorpusTest)",
        ),
        ("files.flat_map { |file| file }", "Array(String)"),
        ("files.flat_map { |file| [1] }", "Array(Int32)"),
    ] {
        let result = query_with(lib, "hover", &format!("te¦sts = {expr}"));
        assert_eq!(
            result["contents"]["value"],
            format!("tests : {expected}"),
            "{expr}"
        );
    }
}

#[test]
fn completion_at_empty_shorthand_method() {
    let lib = r#"struct Int32
  def even? : Bool; true; end
end
struct Range(B, E)
  def map(& : B -> U) forall U; end
end"#;
    for src in ["(1..4).map(&.¦)", "(1..4).map(&.ev¦)", "(1..4).map(&.¦"] {
        let items = query_with(lib, "completion", src);
        let item = items
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["label"] == "even?")
            .unwrap_or_else(|| panic!("{src}: {items}"));
        assert_eq!(
            item["textEdit"]["range"]["start"],
            json!({"line":1,"character":13})
        );
        assert_eq!(
            item["textEdit"]["range"]["end"]["character"],
            src.find('¦').unwrap()
        );
    }
}

#[test]
fn loop_updates_and_yields_are_independent_of_method_names() {
    let lib = r#"module Enumerable(T)
  def each_with_index(&)
    yield "label", true
  end
end
class Meter
  include Enumerable(Int32)
  def visit(start = 0, &)
    cursor = start
    5.times do
      yield cursor
      cursor -= 2
    end
  end
end"#;
    let widening = query_with(
        &lib.replace("cursor -= 2", "cursor += 0.5"),
        "hover",
        "Meter.new.visit { |n| ¦n }",
    );
    assert_eq!(widening["contents"]["value"], "n : Float64 | Int32");
    for (call, expected) in [
        ("each_with_index { |a, b| ¦a }", "a : String"),
        ("each_with_index { |a, b| ¦b }", "b : Bool"),
        ("visit { |n| ¦n }", "n : Int32"),
        ("visit(start: 2_i64) { |n| ¦n }", "n : Int64"),
    ] {
        let result = query_with(lib, "hover", &format!("Meter.new.{call}"));
        assert_eq!(result["contents"]["value"], expected, "{call}");
    }
}

#[test]
fn collection_elements_are_independent_of_parameter_spelling() {
    let lib = r#"class Element; end
module Indexable(Element)
  include Enumerable(Element)
  def [](index : Int); fetch(index) { raise "bounds" }; end
end
module Enumerable(Row)
  def zip(*others : Indexable | Iterable | Iterator, &); yield missing; end
end
class List(Value)
  include Indexable(Value)
end"#;
    let hint = query_with(
        lib,
        "hover",
        "def run(rows : List(Element))\nresult = rows[0]\nres¦ult\nend",
    );
    assert_eq!(hint["contents"]["value"], "result : Element");
    for (expr, expected) in [
        ("rows.zip(other) { |pair| pa¦ir }", "pair : {Int32, String}"),
        ("result = rows[0]\nres¦ult", "result : Int32"),
    ] {
        let code = format!("def run(rows : List(Int32), other : List(String))\n{expr}\nend");
        let hint = query_with(lib, "hover", &code);
        assert_eq!(hint["contents"]["value"], expected, "{expr}");
    }
}
