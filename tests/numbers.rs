use microlite::Server;
use serde_json::{Value, json};

// The compiler installs numeric supertypes before opening any SDK files.
// These declarations deliberately don't spell out a superclass.
const LIB: &str = r#"struct Number
  def round(digits : Number, base = 10, *, mode : RoundingMode = :ties_even)
    result = digits
    self.class.new result
  end
  def round(mode : RoundingMode = :ties_even) : self; end
  def self.zero : self; end
  def format(decimal_places : Int? = nil) : String; end
end
struct Float
  def finite? : Bool; end
end
struct Float64
  def read_bits : UInt64; end
end
struct Int
  def round(mode : RoundingMode) : self; end
  def digits : Array(Int32); end
end
module Math
  extend self
  def max(a : Float32, b : Float32) : Float32; end
  def max(a : Float64, b : Float64) : Float64; end
  def max(a, b); end
end
module Other
  def max(a, b); end
end
class Item
  getter angle : Float64
end
struct Number
  def *(other : BigFloat) : BigFloat; end
  def -(other : BigFloat) : BigFloat; end
  def /(other : BigFloat) : BigFloat; end
end
"#;

fn query(kind: &str, snippet: &str) -> Value {
    let mut server = Server::default();
    let uri = "file:///check.cr";
    let (before, after) = snippet.split_once('¦').unwrap();
    let text = format!("require \"./numbers\"\n{before}{after}\n");
    server.request(
        json!({"method":"microlite/file","params":{"uri":"file:///numbers.cr","text":LIB}}),
    );
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"version":1}}}));
    let position = json!({"line":before.matches('\n').count()+1, "character":before.rsplit('\n').next().unwrap().encode_utf16().count()});
    let reply = server.request(json!({"id":1,"method":format!("textDocument/{kind}"),"params":{
        "textDocument":{"uri":uri},"position":position,
        "range":{"start":{"line":0,"character":0},"end":{"line":text.matches('\n').count(),"character":0}}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn target(snippet: &str, line: usize) {
    let results = query("definition", snippet);
    assert_eq!(results.as_array().unwrap().len(), 1, "{snippet}\n{results}");
    assert_eq!(results[0]["uri"], "file:///numbers.cr");
    assert_eq!(
        results[0]["range"]["start"]["line"], line,
        "{snippet}\n{results}"
    );
}

#[test]
fn primitive_ancestry_is_available_through_reopened_sdk_types() {
    for value in [
        "1.0", "1_f32", "1_i8", "1_i16", "1", "1_i64", "1_i128", "1_u8", "1_u16", "1_u32", "1_u64",
        "1_u128",
    ] {
        target(&format!("{value}.rou¦nd"), 5);
        target(&format!("{value}.rou¦nd(2)"), 1);
    }
    target("1.0.fi¦nite?", 10);
    target("1_u32.dig¦its", 17);
    target("Float64.ze¦ro", 6);
    target("def draw(row : Item)\n row.angle.ro¦und.to_i\nend", 5);
    assert_eq!(
        query(
            "definition",
            "module Mine; struct Float64; end; end\nMine::Float64.new.ro¦und"
        ),
        json!([])
    );
    assert_eq!(
        query("definition", "def render(n : Float64?)\n n.rou¦nd\nend"),
        json!([])
    );
}

#[test]
fn overloads_like_round_prefer_the_closest_matching_numeric_restriction() {
    target("3.14.ro¦und(digits: 1)", 1);
    target("3.14.ro¦und(mode: :ties_even)", 5);
    target("3.14.round(1).rea¦d_bits", 13);
    target("3.14.round.rea¦d_bits", 13);
    target("def run(n : Int32)\n 3.14.rou¦nd(n)\nend", 1);
    assert_eq!(
        query("hover", "3.14.ro¦und(1)")["contents"]["value"],
        "def round(digits : Number, base = 10, *, mode : RoundingMode = :ties_even) : Float64"
    );
    let unknown = query("definition", "3.14.ro¦und(unknown)");
    assert_eq!(unknown.as_array().unwrap().len(), 2);
    let hints = query("inlayHint", "3.14.round(1¦)");
    assert_eq!(hints[0]["label"], "digits:");
    let choices = "def f(x : Number); end\ndef f(x : Int); end\ndef f(x : Int32); end\n";
    for (literal, line) in [("1.0", 1), ("1_u8", 2), ("1", 3)] {
        let call = format!("{choices}f¦({literal})");
        let targets = query("definition", &call);
        assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
        assert_eq!(targets[0]["range"]["start"]["line"], line);
        let help = query("signatureHelp", &format!("{choices}f({literal}¦)"));
        assert_eq!(help["activeSignature"], line - 1);
    }
}

#[test]
fn numeric_bounds_preserve_the_unknown_arm_and_concrete_promotions() {
    for (lhs, op, rhs, ty) in [
        ("Number", "/", "Int32", "~(Float32 | Float64)"),
        ("Float", "/", "Float64", "~Float64"),
        ("Int", "/", "Int", "~Float64"),
        ("Int", "*", "Int32", "~Int"),
        ("Int", "//", "Int32", "~Int"),
        ("UInt8", "%", "Int32", "UInt8"),
        ("UInt64", "<<", "Int32", "UInt64"),
        ("UInt8", "&+", "Int32", "UInt8"),
        ("Int32", "&*", "Int64", "Int32"),
        ("UInt8", "|", "UInt32", "UInt8"),
        ("Int8", ">>", "UInt32", "Int8"),
        ("Int32", ">>", "Float32", "_"),
        ("Float64", "<<", "Int32", "_"),
        ("Number", "-", "Int32", "~Number"),
        ("Float64", "*", "Number", "~Float64"),
        ("Float64", "*", "Float32", "Float64"),
        ("Other::Number", "*", "Int32", "_"),
    ] {
        let src = format!("def f(a : {lhs}, b : {rhs})\n ¦value = a {op} b\nend");
        assert_eq!(
            query("hover", &src)["contents"]["value"],
            format!("value : {ty}"),
            "{src}"
        );
    }
}

#[test]
fn a_numeric_pipeline_infers_inputs_intermediate_indices_and_results_without_callers() {
    let types = r#"struct Number
  def abs : self; end
  def sign : Int32; end
end
struct Duration
  def abs : self; end
  def sign : Int32; end
  def /(by : Int32) : Duration; end
end
struct Float32
  def abs : Float32; end
  def /(by : Int32) : Float32; end
  def floor : Float32; end
  def to_i : Int32; end
end
struct Float64
  def abs : Float64; end
  def /(by : Int32) : Float64; end
  def floor : Float64; end
  def to_i : Int32; end
  def *(by : Int32) : self; end
  def *(by : Float64) : self; end
end
struct Int32; end
struct BigFloat < Float; end
class Array(T)
  def [](index : Int) : T; end
  def [](range : Range) : Array(T); end
end"#;
    let body = r#"def sample(input, gain)
  magnitude = input.abs
  index = (magnitude / 4).floor.to_i
  direction = input.sign
  entry = [1.25][index]
  output = entry * gain * direction
end"#;
    for calls in ["", "sample(false, nil)", "sample(1.0, 2)"] {
        for (name, ty) in [
            ("input", "~Number"),
            ("gain", "~Number"),
            ("magnitude", "~Number"),
            ("index", "~Int32"),
            ("direction", "~Int32"),
            ("entry", "~Float64"),
            ("output", "~Float64"),
        ] {
            let marked = body.replacen(name, &format!("¦{name}"), 1);
            let src = format!("{types}\n{marked}\n{calls}");
            assert_eq!(
                query("hover", &src)["contents"]["value"],
                format!("{name} : {ty}"),
                "{calls}: {name}"
            );
        }
    }
}

#[test]
fn navigation_survives_arithmetic_interpolation_and_calls_on_extended_modules() {
    target("Math.ma¦x(1.0, 2.0)", 22);
    target("(1.0 * 0.62).round.rea¦d_bits", 13);
    target("(1.0 / 2).round(3).rea¦d_bits", 13);
    target(
        "def scale(x : Float64)\n d = Math.max(x - 1.0, 1.0)\n ((x - 2) / d * 1.5).rou¦nd(1)\nend",
        1,
    );
    target(
        r##"def wind(v : Float64)
  "#{(v * 0.621371).ro¦und.to_i} mph"
end"##,
        5,
    );
    target(
        "def temp(v : Float64)\n (v * 9 / 5 + 32).for¦mat(decimal_places: 0)\nend",
        7,
    );
    assert_eq!(query("definition", "Other.ma¦x(1,2)"), json!([]));
    assert_eq!(query("definition", "(1.0 + unknown).ro¦und"), json!([]));
}

#[test]
fn a_chained_comparison_dispatches_to_the_middle_operand() {
    for (expr, ty) in [
        ("1 < 2 < 3", "Bool"),
        ("1 < 2 <= 3 < 4", "Bool"),
        ("1 < 2 < true", "_"),
        ("(1 < 2) < 3", "_"),
        ("1 < 2 < 3.0", "Bool"),
    ] {
        let h = query("hover", &format!("¦check = {expr}"));
        assert_eq!(h["contents"]["value"], format!("check : {ty}"), "{expr}");
    }
}

#[test]
fn a_chained_comparison_uses_both_overloaded_results_and_the_second_definition() {
    let types = "struct First
  def <(middle : Second); true; end
end
struct Second
  def <(last : Int32); :done; end
end";
    let source = format!("{types}\nresult = First.new < Second.new < 3");
    let h = query("hover", &format!("{source}\nres¦ult"));
    assert_eq!(h["contents"]["value"], "result : Bool | Symbol");
    let targets = query("definition", &source.replace("< 3", "¦< 3"));
    assert_eq!(targets.as_array().unwrap().len(), 1);
    assert_eq!(targets[0]["uri"], "file:///check.cr");
    assert_eq!(targets[0]["range"]["start"]["line"], 5);
}
