use microlite::Server;
use serde_json::json;

const LIB: &str = r#"class Parcel(Value, Key)
  def initialize(key : Key, contents : Array(Value)); end
  def value : Value; end
  def key : Key; end
end
class Mirror(T)
  def initialize(a : T, b : T); end
end
module Entries(K, V); end
class Table(Key, Value)
  include Entries(Key, Value)
end
class Item
  def code : Symbol; end
end
struct Registry
  def [](key : String, kind : P.class) forall P
    @items[key].as(P)
  end
  def [](key : String) : Object; @items[key]; end
  def fetch?(key : String, kind : P.class) forall P
    @items[key].as?(P)
  end
end
Items = Registry.new
class Store(T)
  class U; end
  def zip(a : U, b : V) : {T, U, V, Store::U} forall U, V; end
end
def split_pair(x : Entries(K, Array(V))) : {V?, K} forall K, V; end
def flip(x : {K, V}) : {V, K} forall K, V; end
def wrap(a : A, *, b : B) : Hash(A, Array(B?)) forall A, B; end
def twice(x : Pair(A, A), y : B) : {A, B} forall A, B; end
def zip(x : A, y : B, z : A) : {A, B} forall A, B; end
def project(x : Entries(K, V), & : V -> U) : Hash(K, U) forall K, V, U; end
def each(x : Entries(K, V), & : {K, V} -> U) : U forall K, V, U; end
def enclose(x : A, & : A -> Array(B)) : {A, B} forall A, B; end
def source(x : A, y : B) forall A, B; x; end
def item_code(x : A, y : B) forall A, B; x.code; end
def constrained(x : Entries(K, V)) : {K, V} forall K, V; end
def constrained(x) : Bool; end
def repeated(x : Pair(A, A)) : A forall A; end
def repeated(x) : String; end
def specific(x : Array(T)) : T forall T; end
def specific(x : Array(Int32)) : Bool; end
def lift(x : Array(T?), y : U) : {T, U} forall T, U; end
def named(x : {left: T, right: U}) : {first: U, second: T} forall T, U; end
def transform(x : T, & : Proc(T, U)) : {T, U} forall T, U; end
def residual(x : T | String) : T forall T; end
def residual_reverse(x : (String | Int32) | T) : T forall T; end
def residual_nested(x : Array(String | T)) : T forall T; end
def residual_int(x : Union(Int, T)) : T forall T; end
def ambiguous(x : T | U) : {T, U} forall T, U; end
def alternate(x : T | String | Int32) : Array(T) forall T; end
def alternate(x) : Symbol; end
class Dictionary(K, V)
  def merge(other : Dictionary(L, W), & : L, V, W -> V | W) : Dictionary(K | L, V | W) forall L, W; end
end
def create(kind : T.class, value : U) : {T, U} forall T, U; end
"#;

fn check(expr: &str, expected: Option<&str>) {
    // Named tuple hints leave out their keys. Hover still checks the type.
    let named = expected.is_some_and(|ty| {
        ty.starts_with('{')
            && ty.ends_with('}')
            && ty[1..]
                .split([',', '}'])
                .next()
                .is_some_and(|field| field.contains(": "))
    });
    let label = if named {
        ": NamedTuple".to_owned()
    } else {
        format!(": {}", expected.unwrap_or("_"))
    };
    check_label(expr, expected, &label);
}

fn check_label(expr: &str, expected: Option<&str>, label: &str) {
    let mut server = Server::default();
    server.request(
        json!({"method":"microlite/file","params":{"uri":"file:///library.cr","text":LIB}}),
    );
    let uri = "file:///main.cr";
    let text = format!(
        r#"require "./library"
def read(items : Table(String, Array(Item)), records : Table(String, Item), mixed : Pair(Bool, Item))
  answer = {expr}
  answer
end"#
    );
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
    let hover = server
        .request(json!({"id":1,"method":"textDocument/hover","params":{
            "textDocument":{"uri":uri},"position":{"line":3,"character":3}
        }}))
        .unwrap();
    assert!(hover.get("error").is_none(), "{hover}");
    assert_eq!(
        hover["result"]["contents"]["value"],
        format!("answer : {}", expected.unwrap_or("_")),
        "{expr}: {hover}"
    );
    let hints = server.request(json!({"id":2,"method":"textDocument/inlayHint","params":{
        "textDocument":{"uri":uri},"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":9}}
    }})).unwrap();
    assert_eq!(hints["result"][0]["label"], label, "{expr}: {hints}");
}

#[test]
fn nested_arguments_match_in_their_own_instantiation() {
    for (expr, ty) in [
        ("split_pair(items)", "{Item?, String}"),
        ("flip({true, 1})", "{Int32, Bool}"),
        ("wrap(:key, b: false)", "Hash(Symbol, Array(Bool?))"),
        ("wrap(1, b: unknown)", "Hash(Int32, Array(~Nil))"),
        (
            "Store(Bool).new.zip(1, :key)",
            "{Bool, Int32, Symbol, Store::U}",
        ),
        ("create(Item, 42)", "{Item, Int32}"),
        ("source(42, true)", "Int32"),
        ("item_code(Item.new, 1)", "Symbol"),
        ("lift([1, nil], false)", "{Int32, Bool}"),
        ("zip(1, :key, unknown)", "{~Int32, Symbol}"),
        ("zip(unknown, :key, 1)", "{~Int32, Symbol}"),
        ("zip(1, :key, flag ? 1 : unknown)", "{~Int32, Symbol}"),
        ("zip(flag ? 1 : unknown, :key, 1)", "{~Int32, Symbol}"),
        (
            "{zip(1, true, 1), zip(false, :x, false)}",
            "{{Int32, Bool}, {Bool, Symbol}}",
        ),
    ] {
        check(expr, Some(ty));
    }
}

#[test]
fn blocks_share_method_bindings_and_supply_new_variables() {
    for (expr, ty) in [
        ("project(records, &.code)", "Hash(String, Symbol)"),
        (
            "project(records) { |item| item.code }",
            "Hash(String, Symbol)",
        ),
        ("project(records) { |item| unknown }", "Hash(String, _)"),
        (
            "each(records) { |key, item| {item.code, key} }",
            "{Symbol, String}",
        ),
        ("each(records) { |pair| pair }", "{String, Item}"),
        ("enclose(1) { |number| [:key] }", "{Int32, Symbol}"),
    ] {
        check(expr, Some(ty));
    }
}

#[test]
fn contradictory_bindings_and_bad_call_shapes_are_rejected() {
    for expr in [
        "twice(mixed, 42)",
        "source(unknown, 42)",
        "zip(1, :key, false)",
        "wrap(:key, false)",
        "project(records)",
        "create(Item.new, 42)",
    ] {
        check(expr, None);
    }
}

#[test]
fn overloads_use_the_same_structural_matching_as_return_types() {
    for (expr, ty) in [
        ("constrained(records)", "{String, Item}"),
        ("constrained(42)", "Bool"),
        ("repeated(mixed)", "String"),
        ("specific([1])", "Bool"),
        ("specific([:key])", "Symbol"),
    ] {
        check(expr, Some(ty));
    }
}

#[test]
fn named_tuple_slots_are_matched_by_label() {
    check(
        "named({right: :right, left: 42})",
        Some("{first: Symbol, second: Int32}"),
    );
    check(
        "named({left: true, right: missing})",
        Some("{first: _, second: Bool}"),
    );
    check("named({left: 42, other: true})", None);
}

#[test]
fn proc_block_restrictions_bind_inputs_and_outputs() {
    check(
        "transform(Item.new) { |item| item.code }",
        Some("{Item, Symbol}"),
    );
    check("transform(Item.new, &.code)", Some("{Item, Symbol}"));
}

#[test]
fn union_restrictions_bind_the_residual_after_all_fixed_members() {
    for (expr, ty) in [
        ("residual(42)", "Int32"),
        (r#"residual(flag ? "ok" : false)"#, "Bool"),
        (
            r#"residual(flag ? "ok" : flag ? 1 : false)"#,
            "Bool | Int32",
        ),
        (
            r#"residual_reverse(flag ? 1 : flag ? "ok" : :tag)"#,
            "Symbol",
        ),
        (r#"residual_nested(["x", true])"#, "Bool"),
        ("residual_int(flag ? 1 : true)", "Bool"),
        (r#"residual(flag ? "ok" : flag ? 1 : unknown)"#, "~Int32"),
        (r#"alternate(flag ? 1 : "ok")"#, "Symbol"),
        (r#"alternate(flag ? 1 : false)"#, "Array(Bool)"),
    ] {
        check(expr, Some(ty));
    }
    check("ambiguous(1)", None);
    check("ambiguous(flag ? 1 : false)", None);
}

#[test]
fn a_block_may_return_either_previously_bound_member() {
    for body in ["left", "right", "flag ? left : right"] {
        let expr = format!(
            "Dictionary(String, Bool).new.merge(Dictionary(Symbol, Int32).new) {{ |key, left, right| {body} }}"
        );
        check(&expr, Some("Dictionary(String | Symbol, Bool | Int32)"));
    }
}

#[test]
fn bare_generic_constructors_bind_owner_slots_in_declaration_order() {
    for (expr, ty) in [
        ("Parcel.new(:key, [1])", "Parcel(Int32, Symbol)"),
        (
            "Parcel.new(contents: [Item.new], key: true).value.code",
            "Symbol",
        ),
        ("Parcel.new(42, [false]).key", "Int32"),
        ("Parcel.new(:key, unknown)", "Parcel(_, Symbol)"),
        ("Parcel.new(:key, Array.new)", "Parcel(_, Symbol)"),
        ("Mirror.new(1, 2)", "Mirror(Int32)"),
    ] {
        check(expr, Some(ty));
    }
    check_label(
        "Parcel(Int32, Symbol).new(:key, [1])",
        Some("Parcel(Int32, Symbol)"),
        ":",
    );
    check("Mirror.new(1, false)", None);
    check("Parcel(Int32, Symbol).new(:key, [true])", None);
}

#[test]
fn indexed_casts_bind_the_class_argument_at_each_call() {
    check(r#"Items["first", Item]"#, Some("Item"));
    check(r#"Items["second", String]"#, Some("String"));
    check(r#"Items.fetch?("first", Item)"#, Some("Item?"));
    check(r#"Items["first"]"#, Some("Object"));
}
