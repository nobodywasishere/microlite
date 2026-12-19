use microlite::Server;
use serde_json::{Value, json};

fn query(method: &str, source: &str) -> Value {
    let uri = "file:///app/main.cr";
    let (prefix, rest) = source.split_once('¦').unwrap();
    let mut server = Server::default();
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"text":format!("{prefix}{rest}\n"),"version":1}
    }}));
    let position = json!({"line":prefix.matches('\n').count(),
        "character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()});
    let result = server.request(json!({"method":format!("textDocument/{method}"),"id":1,"params":{
        "textDocument":{"uri":uri},"position":position,"context":{"includeDeclaration":false},
        "range":{"start":{"line":0,"character":0},"end":{"line":source.lines().count(),"character":0}}
    }})).unwrap();
    assert!(result.get("error").is_none(), "{result}");
    result["result"].clone()
}

fn points_to(source: &str, line: usize, column: usize) {
    let defs = query("definition", source);
    assert_eq!(defs.as_array().unwrap().len(), 1, "{source} {defs}");
    assert_eq!(
        defs[0]["range"]["start"],
        json!({"line":line,"character":column}),
        "{source}"
    );
}

#[test]
fn exported_functions_bind_their_own_typed_parameters_and_hide_outer_locals() {
    let source = r#"struct Int128
  def convert : UInt128; end
end
input = "outer"
fun widen(input : Int128) : UInt128
  input.convert
end
fun other : Int32
  input
end"#;
    points_to(&source.replace("input.convert", "inp¦ut.convert"), 4, 10);
    points_to(&source.replace("input.convert", "input.conv¦ert"), 1, 6);
    assert_eq!(
        query("hover", &source.replace("input.convert", "inp¦ut.convert"))["contents"]["value"],
        "input : Int128"
    );
    let refs = query(
        "references",
        &source.replace("input : Int128", "in¦put : Int128"),
    );
    assert_eq!(refs.as_array().unwrap().len(), 1, "{refs}");
    assert_eq!(refs[0]["range"]["start"], json!({"line":5,"character":2}));
    assert_eq!(
        query("definition", &source.replace("  input\n", "  inp¦ut\n")),
        json!([])
    );
    assert_eq!(
        query("hover", &format!("{source}\ninp¦ut"))["contents"]["value"],
        "input : String"
    );
}

#[test]
fn exported_and_library_calls_keep_return_types_and_parameter_labels() {
    let defs = r#"struct Int32
  def tag : Int32; end
end
fun identity(value : Int32) : Int32
  value
end
lib Native
  fun combine = combine_v2(Int32, length : Int32) : Int32
end"#;
    points_to(&format!("{defs}\nide¦ntity(3)"), 3, 4);
    points_to(&format!("{defs}\nNative.com¦bine(1, 2)"), 7, 6);
    points_to(&format!("{defs}\nNative.combine(1, 2).ta¦g"), 1, 6);
    assert_eq!(
        query("definition", &format!("{defs}\nNative.combine_v¦2(1, 2)")),
        json!([])
    );
    let signature = query("signatureHelp", &format!("{defs}\nNative.combine(1, ¦2)"));
    assert_eq!(signature["activeParameter"], 1, "{signature}");
    assert_eq!(
        signature["signatures"][0]["parameters"],
        json!([{"label":"Int32"},{"label":"length : Int32"}])
    );
    let variadic = defs.replace("length : Int32)", "length : Int32, ...)");
    let signature = query(
        "signatureHelp",
        &format!("{variadic}\nNative.combine(1, 2, 3, ¦4)"),
    );
    assert_eq!(signature["activeParameter"], 2, "{signature}");
    assert_eq!(signature["signatures"][0]["parameters"][2]["label"], "...");
    let hints = query(
        "inlayHint",
        &format!("{defs}\n¦identity(3)\nNative.combine(1, 2)"),
    );
    let labels: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|hint| hint["kind"] == 2)
        .map(|hint| (&hint["label"], &hint["position"]["character"]))
        .collect();
    assert_eq!(json!(labels), json!([["value:", 9], ["length:", 18]]));
}

#[test]
fn layout_expressions_produce_int32_in_calls_and_untyped_return_summaries() {
    for expr in [
        "sizeof(Int64)",
        "alignof(Int64)",
        "instance_sizeof(Box)",
        "instance_alignof(Box)",
        "offsetof(Box, @x)",
    ] {
        let defs = format!(
            "struct Int32\n  def tag; end\nend\nclass Box\n  @x = 0\nend\ndef inspect_layout\n  {expr}\nend"
        );
        points_to(&format!("{defs}\n{expr}.ta¦g"), 1, 6);
        points_to(&format!("{defs}\ninspect_layout.ta¦g"), 1, 6);
        assert_eq!(
            query("hover", &format!("{defs}\nresult = {expr}\nres¦ult"))["contents"]["value"],
            "result : Int32"
        );
    }
}

#[test]
fn macro_selected_ffi_receivers_follow_computed_constants() {
    let source = r#"lib A
  fun thing : Int32
end
lib B
  fun thing : Int32
end
module Config
  USE_A = {{ expression }}
end
{{ Config::USE_A ? A : B }}.th¦ing"#;
    points_to(&source.replace("expression", "true"), 1, 6);
    points_to(&source.replace("expression", "false"), 4, 6);
    assert_eq!(
        query("definition", &source.replace("expression", "unknown()")),
        json!([])
    );
}

#[test]
fn library_calls_keep_the_declared_return_across_c_conversions() {
    let api = r#"struct Pointer(T)
  def empty? : Bool; end
end
class Other
  def empty? : Bool; end
end
lib Native
  alias Count = UInt64
  type Context = Void
  type Handle = Void
  fun create = create_handle(min : Count, max : Count, ctx : Context*) : Handle*
  fun destroy(handle : Handle*) : Int32
  fun callback(fn : Int32 -> Int32) : Int32
  fun identify(raw : Void*) : Int32
end"#;
    for call in [
        "Native.create(32_768, 1_048_576, nil)",
        "Native.create(1_u64, 4_u64, nil)",
        "Native.create(max: 4, ctx: nil, min: 2)",
    ] {
        let source = format!("{api}\ndef unused\n  ptr = {call}\n  ptr.em¦pty?\nend");
        points_to(&source, 1, 6);
        let hover = query("hover", &source.replace("ptr.em¦pty?", "pt¦r"));
        assert_eq!(
            hover["contents"]["value"], "ptr : Pointer(Native::Handle)",
            "{call} {hover}"
        );
    }
    for call in [
        "Native.callback(nil)",
        "Native.destroy(nil)",
        "Native.identify(raw)",
    ] {
        let source = format!("{api}\ndef unused(raw : UInt8*)\n  result = {call}\n  res¦ult\nend");
        let hover = query("hover", &source);
        assert_eq!(
            hover["contents"]["value"], "result : Int32",
            "{call} {hover}"
        );
    }
}

#[test]
fn native_conversions_do_not_change_dispatch_for_regular_methods() {
    let api = r#"class Test
  def self.create(count : UInt64, ctx : Void*) : String; end
  def self.create(count : Int32, ctx : Nil) : Bool; end
end"#;
    points_to(&format!("{api}\nTest.cre¦ate(3, nil)"), 2, 11);
    let source = format!("{api}\nresult = Test.create(3, nil)\nres¦ult");
    assert_eq!(
        query("hover", &source)["contents"]["value"],
        "result : Bool"
    );
}

#[test]
fn numeric_literals_follow_declared_c_aliases_even_when_a_target_guard_is_missing() {
    let api = r#"lib System
  alias Word = ArchitectureSize
  alias Length = Word
end
lib Native
  fun allocate(bytes : System::Length) : UInt8*
end"#;
    for length in [
        "",
        "alias ArchitectureSize = UInt64",
        "alias ArchitectureSize = Int32",
    ] {
        let code = format!("{length}\n{api}\nptr = Native.allocate(64)\np¦tr");
        let hover = query("hover", &code);
        assert_eq!(
            hover["contents"]["value"], "ptr : Pointer(UInt8)",
            "{code} {hover}"
        );
    }
}

#[test]
fn a_conversion_must_be_supported_by_the_c_parameter_and_argument() {
    let api = r#"lib Native
  alias Flag = Bool
  alias Number = UInt64
  type Handle = Void
  fun read(length : Number, context : Handle*) : Int32
  fun set(flag : Flag) : Int32
  fun absent(size : MissingType) : Int32
end"#;
    for expr in [
        "Native.read(false, nil)",
        "Native.read(nil, nil)",
        "Native.read(4, true)",
        "Native.read(4, raw)",
        "Native.set(1)",
        "Native.absent(1)",
    ] {
        let source = format!("{api}\ndef unused(raw : UInt8*)\n  result = {expr}\n  res¦ult\nend");
        assert_eq!(
            query("hover", &source)["contents"]["value"],
            "result : _",
            "{expr}"
        );
    }
}

fn result_type(api: &str, call: &str, expected: &str) {
    let source = format!("{api}\nresult = {call}\nres¦ult");
    assert_eq!(
        query("hover", &source)["contents"]["value"],
        format!("result : {expected}"),
        "{call}"
    );
}

#[test]
fn lib_fields_share_the_source_declaration_and_expose_their_abi_types() {
    let api = r#"lib Native
  alias Coordinate = Int32
  type Token = UInt16
  struct Pair
    x, y : Coordinate
    token : Token
  end
  union Bits
    float : Float32
    bits : UInt32
  end
  $status = real_status : Int16
end"#;
    for (expr, ty) in [
        ("Native::Pair.new.x", "Int32"),
        ("Native::Pair.new.y", "Int32"),
        ("Native::Pair.new.token", "Native::Token"),
        ("Native::Bits.new.float", "Float32"),
        ("Native::Bits.new.bits", "UInt32"),
        ("Native.status", "Int16"),
    ] {
        result_type(api, expr, ty);
    }
    points_to(&format!("{api}\nNative::Pair.new.¦y"), 4, 7);
    points_to(&format!("{api}\nNative.sta¦tus"), 11, 3);
    points_to(&format!("{api}\nNative::Pair.new.¦x = 1"), 4, 4);
    points_to(&format!("{api}\nNative.sta¦tus = 2_i16"), 11, 3);
}

#[test]
fn lib_conversions_check_the_result_of_to_unsafe_and_callback_parameters() {
    let api = r#"lib Native
  alias BytePtr = UInt8*
  alias Compare = Int32, Int32 -> Int32
  fun print(ptr : BytePtr, ...) : Int32
  fun compare(left : Int32, right : Int32, f : Compare) : Int32
  fun subscribe(f : Int32 -> Void) : Bool
  fun context(p : Void*) : Bool
end
class String
  def to_unsafe : UInt8*; end
end
struct Label
  def to_unsafe; "label".to_unsafe; end
end
struct Other
  def to_unsafe : Int32*; end
end
struct TakesArg
  def to_unsafe(x : Int32) : UInt8*; end
end"#;
    for (call, expected) in [
        (r#"Native.print("%d", 123)"#, "Int32"),
        ("Native.print(Label.new)", "Int32"),
        ("Native.print(ptr: Label.new)", "Int32"),
        ("Native.context(Other.new)", "Bool"),
        ("Native.print(Other.new)", "_"),
        ("Native.print(TakesArg.new)", "_"),
        ("Native.print(123)", "_"),
        ("Native.print", "_"),
        (
            "Native.compare(1, 2, ->(a : Int32, b : Int32) { a <=> b })",
            "Int32",
        ),
        (
            "Native.compare(1, 2, ->(a : Int32, b : Int32) { true })",
            "_",
        ),
        ("Native.compare(1, 2, ->(a : Int32) { a })", "_"),
        ("Native.subscribe(->(a : Int32) { true })", "Bool"),
        ("Native.subscribe(->(a : Int64) { true })", "_"),
        ("Native.subscribe(nil)", "Bool"),
    ] {
        result_type(api, call, expected);
    }
}

#[test]
fn exported_functions_do_not_apply_lib_conversions() {
    let api = "fun check(x : UInt8*) : Bool; true; end";
    result_type(api, "check(nil)", "_");
    result_type(api, "check(false)", "_");
    result_type(api, "check(out value)", "_");
}

#[test]
fn variadic_arguments_must_have_a_c_representation() {
    let api = r#"lib Native
  fun report(n : UInt64, ...) : Int32
end
struct Count
  def to_u64! : UInt64; end
end
struct Broken
  def to_u64! : UInt8; end
end
struct Message
  def to_unsafe : UInt8*; end
end
struct NonPrimitive
  def to_unsafe : Message; end
end"#;
    for expr in [
        "Native.report(Count.new, 123, nil)",
        "Native.report(1, Message.new)",
    ] {
        result_type(api, expr, "Int32");
    }
    for expr in [
        "Native.report(Broken.new)",
        "Native.report(1, Count.new)",
        "Native.report(1, NonPrimitive.new)",
        "Native.report(1, out value)",
    ] {
        result_type(api, expr, "_");
    }
}

#[test]
fn out_arguments_bind_the_pointee_only_on_matching_lib_calls() {
    let api = r#"lib Native
  alias Count = UInt32
  alias Target = Count*
  fun read(flag : Bool, result : Target) : Bool
  fun read_pointer(UInt8**) : Int32
  fun address(x : Void*) : Int32
  type Opaque = Void
  fun void_handle(x : Opaque*) : Int32
end"#;
    for call in [
        "Native.read(true, out count)",
        "ok = Native.read(result: out count, flag: false)",
        "ok = Native.read(true, out count)",
    ] {
        let src = format!("{api}\n{call}\nco¦unt");
        assert_eq!(
            query("hover", &src)["contents"]["value"],
            "count : UInt32",
            "{call}"
        );
        points_to(&src, api.lines().count(), call.find("count").unwrap());
        let hints = query("inlayHint", &src);
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == ": UInt32"),
            "{hints}"
        );
    }
    result_type(
        &format!("{api}\nNative.read_pointer(out buffer)"),
        "buffer",
        "Pointer(UInt8)",
    );
    result_type(api, "Native.read(true, out _)", "Bool");
    result_type(api, "Native.read(out flag, nil)", "_");
    result_type(api, "Native.address(out ptr)", "_");
    result_type(api, "Native.void_handle(out ptr)", "_");
    result_type(&format!("{api}\nNative.read(123, out count)"), "count", "_");
    result_type(
        &format!("{api}\nNative.read(true, out count)\ncount = 3"),
        "count",
        "Int32",
    );
}
