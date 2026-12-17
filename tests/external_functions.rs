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
