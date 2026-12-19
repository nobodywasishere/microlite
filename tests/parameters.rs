use microlite::Server;
use serde_json::{Value, json};

const URI: &str = "file:///src/main.cr";
const SERVICE: &str = "# Parse a lucky query.\n#\n# Returns *text* and a flag.\ndef detect_feeling_lucky(q : String) : {String, Bool}\n  {q, false}\nend\n";

fn position(text: &str) -> Value {
    json!({"line":text.matches('\n').count(),"character":text.rsplit('\n').next().unwrap().encode_utf16().count()})
}

fn run(server: &mut Server, method: &str, source: &str) -> Value {
    let clean = source.replace(['¦', '«', '»'], "");
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":URI,"version":1,"text":clean
        }}}),
    );
    let mut params = json!({"textDocument":{"uri":URI}});
    if let Some((left, _)) = source.split_once('¦') {
        params["position"] = position(left);
    } else {
        let (begin, end) = if let Some((before, marked)) = source.split_once('«') {
            (
                position(before),
                position(&format!("{before}{}", marked.split_once('»').unwrap().0)),
            )
        } else {
            (position(""), position(source))
        };
        params["range"] = json!({"start":begin,"end":end});
    }
    let reply = server
        .request(json!({"id":1,"method":format!("textDocument/{method}"),"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{source}\n{reply}");
    reply["result"].clone()
}

fn signature(source: &str) -> Value {
    run(&mut Server::default(), "signatureHelp", source)
}

fn hints(source: &str) -> Value {
    // These specs exercise argument labels. Type hints have their own
    // checks, including ordering when both providers contribute.
    let mut items = run(&mut Server::default(), "inlayHint", source);
    items.as_array_mut().unwrap().retain(|h| h["kind"] == 2);
    items
}

fn labels(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["label"].as_str().unwrap())
        .collect()
}

#[test]
fn help_is_available_immediately_and_while_typing_the_first_argument() {
    for call in [
        "detect_feeling_lucky(¦)",
        "detect_feeling_lucky(¦",
        "detect_feeling_lucky(  ¦",
        "detect_feeling_lucky(\"ka¦gi\")",
        "detect_feeling_lucky(query¦",
        "detect_feeling_lucky query¦",
    ] {
        let result = signature(&format!("{SERVICE}{call}"));
        assert_eq!(result["activeSignature"], 0, "{call}: {result}");
        assert_eq!(result["activeParameter"], 0, "{call}: {result}");
        let first = &result["signatures"][0];
        assert_eq!(
            first["label"],
            "def detect_feeling_lucky(q : String) : {String, Bool}"
        );
        assert_eq!(first["parameters"], json!([{"label":"q : String"}]));
        assert_eq!(
            first["documentation"],
            json!({"kind":"markdown","value":"Parse a lucky query.\n\nReturns *text* and a flag."})
        );
    }
}

#[test]
fn nested_calls_containers_quoted_commas_and_multiline_arguments() {
    let defs = "def outer(a, b, c); end\ndef inner(x, y); end\n";
    for (call, name, i) in [
        ("outer(inner(1, ¦2), 3, 4)", "inner", 1),
        ("outer(inner(1, 2)¦, 3, 4)", "outer", 0),
        ("outer(inner(1, 2), ¦3, 4)", "outer", 1),
        ("outer([1,2], {1,2}, ¦3)", "outer", 2),
        ("outer(\"a, b\", # note\n  inner(1, 2),\n  ¦)", "outer", 2),
        ("outer(1, ¦", "outer", 1),
        ("outer(1, inner(¦", "inner", 0),
        ("outer(1, inner(1, ¦), 2)", "inner", 1),
        ("outer \"ab\", ¦true, 3", "outer", 1),
    ] {
        let result = signature(&format!("{defs}{call}"));
        assert_eq!(result["activeParameter"], i, "{call} {result}");
        assert!(
            result["signatures"][0]["label"]
                .as_str()
                .unwrap()
                .starts_with(&format!("def {name}(")),
            "{call}: {result}"
        );
    }
}

#[test]
fn named_arguments_select_by_external_name_not_position() {
    let header =
        "def search(from site : String, limit : Int32 = 10, *, exact : Bool = false); end\n";
    for (call, i) in [
        ("search(exact: ¦true, from: \"kagi\")", 2),
        ("search(from: \"x\", exact: ¦)", 2),
        ("search(exact: ¦", 2),
        ("search(limit: 1, from: ¦\"x\")", 0),
        ("search(\"x\", ¦2)", 1),
    ] {
        let result = signature(&format!("{header}{call}"));
        assert_eq!(result["activeParameter"], i, "{call}: {result}");
        assert_eq!(
            labels(&result["signatures"][0]["parameters"]),
            [
                "from site : String",
                "limit : Int32 = 10",
                "exact : Bool = false"
            ]
        );
    }
}

#[test]
fn constructor_instance_and_class_method_signatures_are_resolved_separately() {
    let header = "class Client
  # Create a client.
  @[Deprecated]
  def initialize(@host : String); end
  def self.fetch(url : String); end
  def fetch(id : Int32); end
  private def reset(token : String); end
end
client = Client.new(\"localhost\")
";
    for (call, label) in [
        ("Client.new(¦)", "def initialize(@host : String)"),
        ("Client.new(¦", "def initialize(@host : String)"),
        ("Client.fetch(¦)", "def self.fetch(url : String)"),
        ("client.fetch(¦)", "def fetch(id : Int32)"),
        ("client.fetch(¦", "def fetch(id : Int32)"),
        ("Client.new(\"x\").fetch(¦)", "def fetch(id : Int32)"),
    ] {
        let result = signature(&format!("{header}{call}"));
        assert_eq!(labels(&result["signatures"]), [label], "{call}: {result}");
        if call.starts_with("Client.new(¦") {
            assert_eq!(
                result["signatures"][0]["documentation"]["value"],
                "Create a client."
            );
        }
    }
    assert!(signature(&format!("{header}client.reset(¦)")).is_null());
    assert_eq!(
        labels(&hints(&format!(
            "{header}client.fetch(1)\nClient.fetch(\"url\")\nclient.reset(\"test\")"
        ))),
        ["host:", "id:", "url:"]
    );
}

#[test]
fn constructor_lookup_stops_at_the_first_initializer_owner() {
    let declarations = r#"class Base
  def initialize(message : String, cause : Base? = nil); end
  def self.new(message : String, code : Int32); end
end
class Intermediate < Base; end
class Report < Intermediate
  def initialize(line : Int32, column : Int32, size : Int32); end
  def self.new(message : String, location : Position); end
end
class Diagnostic < Report; end
"#;
    for owner in ["Report", "Diagnostic"] {
        let source = format!("{declarations}{owner}.n¦ew(\"message\", info.location)");
        let def = run(&mut Server::default(), "definition", &source);
        assert_eq!(def.as_array().unwrap().len(), 1, "{owner}: {def}");
        assert_eq!(def[0]["range"]["start"]["line"], 7);
        let call = format!("{declarations}{owner}.new(\"message\", info.origin)");
        assert_eq!(labels(&hints(&call)), ["message:", "location:"]);
        let sig = signature(&format!("{declarations}{owner}.new(¦)"));
        assert_eq!(
            labels(&sig["signatures"]),
            [
                "def self.new(message : String, location : Position)",
                "def initialize(line : Int32, column : Int32, size : Int32)"
            ],
            "{owner}: {sig}"
        );
    }
}

#[test]
fn constructor_lookup_preserves_local_factories_and_all_nearest_initializers() {
    let declarations = r#"class Parent(T)
  def initialize(item : T); end
  def initialize(item : T, weight : Int32); end
end
class Child < Parent(String)
  def self.new(enabled : Bool); end
end
"#;
    for (args, line) in [("true", 5), ("\"x\"", 1), ("\"x\", 2", 2)] {
        let source = format!("{declarations}Child.ne¦w({args})");
        let def = run(&mut Server::default(), "definition", &source);
        assert_eq!(def.as_array().unwrap().len(), 1, "{source}: {def}");
        assert_eq!(def[0]["range"]["start"]["line"], line, "{source}: {def}");
    }
    let same = "class Token\n def initialize(value : String); end\n def self.new(value : String); end\nend";
    let result = signature(&format!("{same}\nToken.new(¦)"));
    assert_eq!(
        labels(&result["signatures"]),
        ["def self.new(value : String)"]
    );
}

#[test]
fn overloads_are_shown_and_arity_selects_the_active_signature() {
    let defs = "def read(path : String); end\ndef read(offset : Int32, count : Int32); end\n";
    let result = signature(&format!("{defs}read(1, ¦)"));
    assert_eq!(result["signatures"].as_array().unwrap().len(), 2);
    assert_eq!(result["activeSignature"], 1);
    assert_eq!(result["activeParameter"], 1);
    assert_eq!(
        labels(&hints(&format!("{defs}read(1, 2)\nread(\"data\")"))),
        ["offset:", "count:", "path:"]
    );
}

#[test]
fn no_help_outside_calls_or_inside_definition_headers_and_comments() {
    for fragment in [
        "detect_feeling_lucky¦()",
        "detect_feeling_lucky()¦",
        "unknown(¦)",
        "# detect_feeling_lucky(¦",
        "\"detect_feeling_lucky(¦)\"",
        "def detect_feeling_lucky(¦q); end",
        "def detect_feeling_lucky(¦",
        "detect_feeling_lucky(1 # test¦\n)",
    ] {
        assert_eq!(
            signature(&format!("{SERVICE}{fragment}")),
            Value::Null,
            "{fragment}"
        );
    }
}

#[test]
fn parameter_hints_have_exact_utf16_positions_and_use_requested_range() {
    let prefix = format!("{SERVICE}\"🚀\"; detect_feeling_lucky(");
    let expected =
        json!([{"label":"q:","kind":2,"paddingRight":true,"position":position(&prefix)}]);
    assert_eq!(hints(&format!("{prefix}\"test\")")), expected);
    assert_eq!(
        hints(&format!(
            "{prefix}«\"test\"»)\ndetect_feeling_lucky(\"outside\")"
        )),
        expected
    );
    assert_eq!(hints(&format!("{prefix}\"«test\"»)")), json!([]));
    assert_eq!(hints(&format!("«{prefix}»\"test\")")), json!([]));
    let crlf = prefix.replace('\n', "\r\n");
    assert_eq!(hints(&format!("{crlf}\"test\")")), expected);
}

#[test]
fn hints_skip_named_redundant_and_unknown_arguments() {
    let source = format!(
        "{SERVICE}detect_feeling_lucky(q)
detect_feeling_lucky(@q)
detect_feeling_lucky(input.q)
detect_feeling_lucky(q: \"name\")
detect_feeling_lucky(*args)
detect_feeling_lucky 1
detect_feeling_lucky(other)
unknown(\"test\")"
    );
    assert_eq!(labels(&hints(&source)), ["q:", "q:"]);
}

#[test]
fn nested_hints_in_source_order_ignore_comments_and_macro_text() {
    let source = "def check(message, strict); end
def format(value, base = 10); end
# check(\"ignored\", true)
\"check(ignored, true)\"
macro generate
  check(1, false)
end
check(
  format(3, 16), # reason
  true
)";
    assert_eq!(
        labels(&hints(source)),
        ["message:", "value:", "base:", "strict:"]
    );
}

#[test]
fn ambiguous_overloads_emit_only_parameter_names_that_agree() {
    let source = "def load(path : String, count : Int32); end
def load(io : IO, count : Int32); end
load(value, 2)";
    assert_eq!(labels(&hints(source)), ["count:"]);
}

#[test]
fn splats_blocks_and_external_names_keep_their_own_slots() {
    let defs = "def send(to receiver, *messages, urgent = false, **kwargs, &block); end\n";
    let result = signature(&format!("{defs}send(user, \"a\", ¦\"b\", urgent: true)"));
    assert_eq!(result["activeParameter"], 1);
    assert_eq!(
        labels(&result["signatures"][0]["parameters"]),
        [
            "to receiver",
            "*messages",
            "urgent = false",
            "**kwargs",
            "&block"
        ]
    );
    assert_eq!(
        labels(&hints(&format!(
            "{defs}send(user, \"a\", \"b\", urgent: true) {{ 1 }}"
        ))),
        ["to:"]
    );
    assert_eq!(hints(&format!("{defs}send(*items)")), json!([]));
}

#[test]
fn cross_file_docs_and_hints_refresh_with_the_declaration_index() {
    let mut server = Server::default();
    let caller = "require \"./api\"\ndetect_feeling_lucky(\"x\")";
    for (text, name) in [
        (SERVICE.to_owned(), "q"),
        (SERVICE.replace("q : String", "query : String"), "query"),
    ] {
        server.request(
            json!({"method":"microlite/file","params":{"uri":"file:///src/api.cr","text":text}}),
        );
        let result = run(&mut server, "signatureHelp", &caller.replace("\"x\"", "¦"));
        assert_eq!(
            result["signatures"][0]["documentation"]["value"],
            "Parse a lucky query.\n\nReturns *text* and a flag."
        );
        assert_eq!(
            labels(&run(&mut server, "inlayHint", caller)),
            [format!("{name}:")]
        );
    }
}

#[test]
fn docs_do_not_cross_blank_lines_or_pick_up_trailing_comments() {
    let source = "# unrelated\n\ndef test(x); end\none = 1 # trailing\ndef test(y); end\ntest(¦)";
    let result = signature(source);
    assert_eq!(result["signatures"].as_array().unwrap().len(), 2);
    for sig in result["signatures"].as_array().unwrap() {
        assert!(sig.get("documentation").is_none());
    }
}

#[test]
fn partial_receiver_call_immediately_before_end_survives_a_deleted_argument() {
    let mut server = Server::default();
    server.request(json!({"method":"microlite/file","params":{
        "uri":"file:///src/user.cr","text":"class User\n  def search(q : String, limit : Int32); end\nend"
    }}));
    let prefix = "require \"./user\"\r\ndef greet(user : User)\r\n  user.search(\"🔍\", ";
    let source = format!("{prefix}7)\r\nend\r\n");
    let original = run(&mut server, "signatureHelp", &source.replace("7)", "¦7)"));
    assert_eq!(original["activeParameter"], 1);
    server.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":URI,"version":2},
        "contentChanges":[{"text":source.replace("7)","")}]
    }}));
    let result = server
        .request(
            json!({"id":2,"method":"textDocument/signatureHelp","params":{
                "textDocument":{"uri":URI}, "position":position(prefix)
            }}),
        )
        .unwrap();
    assert_eq!(result["result"], original);
}

#[test]
fn receiver_argument_positions_before_an_end_without_a_closing_paren() {
    let header =
        "class User\n def search(q, limit); end\nend\ndef greet(user : User)\n user.search(";
    for (args, active) in [("", 0), ("\"XX\", ", 1), ("\"🔍\", 7", 1)] {
        let result = signature(&format!("{header}{args}¦\nend"));
        assert_eq!(result["activeParameter"], active, "{args} {result}");
    }
}

#[test]
fn crystal_ditto_reuses_the_original_docs_and_nodoc_remains_hidden() {
    let defs = "# Parse a number.\ndef to_f(strict = true); end\n# :ditto:\n#\n# Also accepts a default.\ndef to_f64(strict = true); end\n# :ditto:\ndef to_f32(strict = true); end\n# :nodoc:\n# Internal.\ndef hidden(x); end\n";
    for (name, value) in [
        ("to_f64", "Parse a number.\n\nAlso accepts a default."),
        ("to_f32", "Parse a number."),
    ] {
        let result = signature(&format!("{defs}{name}(¦)"));
        assert_eq!(result["signatures"][0]["documentation"]["value"], value);
    }
    assert!(
        signature(&format!("{defs}hidden(¦)"))["signatures"][0]
            .get("documentation")
            .is_none()
    );
}

#[test]
fn an_inner_closing_parenthesis_cannot_close_an_unfinished_outer_call() {
    let defs = "def outer(item); end\ndef inner(value); end\n";
    let result = signature(&format!("{defs}outer(inner(1)¦"));
    assert_eq!(result["signatures"][0]["label"], "def outer(item)");
    assert!(signature(&format!("{defs}outer 1\n¦")).is_null());
}

fn destinations(source: &str) -> Vec<u64> {
    run(&mut Server::default(), "definition", source)
        .as_array()
        .unwrap()
        .iter()
        .map(|location| location["range"]["start"]["line"].as_u64().unwrap())
        .collect()
}

#[test]
fn literal_overloads_select_the_same_definition_hover_hint_and_active_signature() {
    let defs = "class String
  def starts_with?(str : String) : Bool; end
  def starts_with?(char : Char) : Bool; end
  def starts_with?(re : Regex, *, options : Int32 = 0) : Bool; end
  def starts_with?(ch : Char, times : Int32) : Bool; end
end\n";
    for (arg, line, name) in [("\"x\"", 1, "str:"), ("'x'", 2, "char:"), ("/x/", 3, "re:")] {
        let call = format!("{defs}\"xyz\".starts_w¦ith?({arg})");
        assert_eq!(destinations(&call), [line], "{arg}");
        let hover = run(&mut Server::default(), "hover", &call);
        let expected = defs
            .lines()
            .nth(line as usize)
            .unwrap()
            .trim()
            .split(';')
            .next()
            .unwrap();
        assert_eq!(hover["contents"]["value"], expected);
        assert_eq!(labels(&hints(&call.replace('¦', ""))), [name]);
        let help = signature(&format!("{defs}\"xyz\".starts_with?({arg}¦)"));
        assert_eq!(help["signatures"].as_array().unwrap().len(), 4);
        assert_eq!(help["activeSignature"], line - 1);
    }
    assert_eq!(
        destinations(&format!("{defs}\"xyz\".starts_w¦ith?('x', 2)")),
        [4]
    );
}

#[test]
fn named_argument_order_and_defaults_use_the_mapped_parameter_types() {
    let defs = "def find(key : String, active : Bool = true); end\ndef find(key : Int32, active : Bool = false); end\n";
    for (args, line) in [("active: true, key: 12", 1), ("key: \"id\"", 0), ("-12", 1)] {
        assert_eq!(destinations(&format!("{defs}fi¦nd({args})")), [line]);
    }
}

#[test]
fn ambiguous_incomplete_or_expanded_values_do_not_guess_a_literal_type() {
    let defs = "def fetch(path : String); end\ndef fetch(count : Int32); end\n";
    for args in [
        "(unknown)",
        "(1, ",
        "(\"ab\"",
        "(*args)",
        "(**opts)",
        "(nil)",
        "()",
    ] {
        let source = format!("{defs}fet¦ch{args}");
        assert_eq!(destinations(&source), [0, 1], "{source}");
        assert_eq!(hints(&source.replace('¦', "")), json!([]));
    }
    let tie = "def fetch(x : String); end\ndef fetch(y : String); end\n";
    assert_eq!(destinations(&format!("{tie}fet¦ch(\"x\")")), [0, 1]);
    assert_eq!(hints(&format!("{tie}fetch(\"x\")")), json!([]));
}

#[test]
fn overload_result_types_flow_into_chained_calls() {
    let defs = "class User
  def name : String; end
end
def find(path : String) : String; end
def find(id : Int32) : User; end\n";
    assert_eq!(destinations(&format!("{defs}find(42).n¦ame")), [1]);
    assert!(destinations(&format!("{defs}find(\"42\").n¦ame")).is_empty());
}

#[test]
fn exact_primitive_restrictions_beat_a_generic_fallback() {
    let values = [
        ("nil", "Nil"),
        ("true", "Bool"),
        (":ok", "Symbol"),
        ("12_u8", "UInt8"),
        ("1.0_f32", "Float32"),
    ];
    let mut defs = String::from("def check(value); end\n");
    for (_, ty) in values {
        defs.push_str(&format!("def check(typed : {ty}); end\n"));
    }
    for (i, (arg, _)) in values.iter().enumerate() {
        assert_eq!(
            destinations(&format!("{defs}ch¦eck {arg}")),
            [i as u64 + 1],
            "{arg}"
        );
    }
}

#[test]
fn char_at_uses_the_overload_that_matches_the_presence_of_a_block() {
    let defs = "class String
  def char_at(index : Int) : Char; end
  def char_at(index : Int, &); yield; end
end\n";
    for (args, line, signature_text) in [
        ("(0)", 1, "def char_at(index : Int) : Char"),
        ("(0) { 'x' }", 2, "def char_at(index : Int, &) : Char"),
        (
            "(0) do\n  'x'\nend",
            2,
            "def char_at(index : Int, &) : Char",
        ),
        ("(0, &fallback)", 2, "def char_at(index : Int, &)"),
    ] {
        let source = format!("{defs}\"abc\".cha¦r_at{args}");
        assert_eq!(destinations(&source), [line], "{args}");
        let hover = run(&mut Server::default(), "hover", &source);
        assert_eq!(hover["contents"]["value"], signature_text);
        let help = signature(&source.replace('¦', "").replace("(0", "(¦0"));
        assert_eq!(help["activeSignature"], line - 1, "{args}: {help}");
        assert_eq!(help["activeParameter"], 0);
        assert_eq!(help["signatures"].as_array().unwrap().len(), 2);
        assert_eq!(labels(&hints(&source.replace('¦', ""))), ["index:"]);
    }
}

#[test]
fn blocks_belong_only_to_their_direct_call_and_change_argument_hints() {
    let defs = "def fetch(offset : Int32, &block : String -> String); end
def fetch(id : Int32); end\n";
    for (call, expected) in [
        ("fetch(1)", vec!["id:"]),
        ("fetch(1) { fetch(2) }", vec!["offset:", "id:"]),
        ("fetch(fetch(1) { \"text\" })", vec!["id:", "offset:"]),
        ("fetch(1, &.strip)", vec!["offset:"]),
        ("fetch 1 do\n  \"x\"\nend", vec!["offset:"]),
    ] {
        assert_eq!(labels(&hints(&format!("{defs}{call}"))), expected, "{call}");
    }
    let forwarded = signature(&format!("{defs}fetch(1, &¦handler)"));
    assert_eq!(forwarded["activeParameter"], 1);
    assert_eq!(forwarded["activeSignature"], 0);
}

#[test]
fn no_argument_overloads_work_with_parentheses_and_bare_receiver_calls() {
    let defs = "class Items
  def each(&); yield; end
  def each; end
end\n";
    for (suffix, line) in [
        ("", 2),
        ("()", 2),
        (" { 1 }", 1),
        (" do\n 1\nend", 1),
        ("() { 1 }", 1),
    ] {
        let source = format!("{defs}Items.new.ea¦ch{suffix}");
        assert_eq!(destinations(&source), [line], "{suffix}");
    }
    let help = signature(&format!("{defs}Items.new.each(¦)"));
    assert_eq!(help["activeSignature"], 1);
    assert!(help.get("activeParameter").is_none());
    let help = signature(&format!("{defs}Items.new.each(¦) {{ 1 }}"));
    assert_eq!(help["activeSignature"], 0);
}

#[test]
fn block_presence_controls_the_return_type_of_a_chain() {
    let defs = "class Result
  def title; end
end
def get(index : Int) : Result; end
def get(index : Int, &) : String; yield; end\n";
    assert_eq!(destinations(&format!("{defs}get(0).ti¦tle")), [1]);
    assert!(destinations(&format!("{defs}get(0) {{ \"\" }}.ti¦tle")).is_empty());
}

#[test]
fn implicit_yield_and_forwarded_blocks_still_select_the_correct_overload() {
    let defs = "def check(value); yield value; end\ndef check(number); \"yield\"; end\n";
    for (call, line) in [
        ("ch¦eck(1)", 1),
        ("ch¦eck(1) { |v| v }", 0),
        ("ch¦eck(1, &fn)", 0),
    ] {
        assert_eq!(destinations(&format!("{defs}{call}")), [line], "{call}");
    }
}

#[test]
fn unfinished_block_does_not_force_the_non_block_target() {
    let defs = "def check(value, &); end\ndef check(number); end\n";
    for call in ["ch¦eck(1) {", "ch¦eck(1) do", "ch¦eck(1, &)"] {
        assert_eq!(destinations(&format!("{defs}{call}")), [0, 1], "{call}");
    }
}

#[test]
fn typed_arguments_and_unfinished_calls_select_the_same_signature_as_literals() {
    let defs = "def set(id : Int32, amount : Int32); end\ndef set(name : String, allowed : Bool); end\ndef run(enabled : Bool)\n";
    for arg in ["enabled", "false", ""] {
        let call = format!("{defs}set(\"cat\", ¦{arg})\nend");
        let help = signature(&call);
        assert_eq!(help["activeSignature"], 1, "{call}: {help}");
        assert_eq!(help["activeParameter"], 1);
        if !arg.is_empty() {
            assert_eq!(
                labels(&hints(&call.replace('¦', ""))),
                ["name:", "allowed:"]
            );
            assert_eq!(
                destinations(&format!("{defs}se¦t(\"cat\", {arg})\nend")),
                [1]
            );
        }
    }
    let defs = "class Stamp\n def write(io : IO) : Nil; end\n def write(format : String) : String; end\nend\ndef draw(t : Stamp, fmt : String)\n";
    let call = format!("{defs}t.wr¦ite(fmt)\nend");
    assert_eq!(destinations(&call), [2]);
    assert_eq!(
        run(&mut Server::default(), "hover", &call)["contents"]["value"],
        "def write(format : String) : String"
    );
}

#[test]
fn overloads_retain_literal_type_arguments_and_match_union_members() {
    for (ty, value, specialized) in [
        ("Array", "[1, 2]", "Array(Int32)"),
        ("Array", "[] of Int32", "Array(Int32)"),
        ("Array", "[[1], [2]]", "Array(Array)"),
        ("Hash", "{1 => true}", "Hash(Int32, Bool)"),
        ("Tuple", "{1, true}", "Tuple(Int32, Bool)"),
    ] {
        let defs =
            format!("def pick(v : {ty}) : String; end\ndef pick(v : {specialized}) : Int32; end\n");
        assert_eq!(
            destinations(&format!("{defs}pi¦ck({value})")),
            [1],
            "{value}"
        );
        let probe = format!("{defs}x = pick({value})\n¦x");
        assert_eq!(
            run(&mut Server::default(), "hover", &probe)["contents"]["value"],
            "x : Int32"
        );
    }
    let defs = "def build(io : IO); end\ndef build(sep); end\ndef build(sep : String | Char | Number); end\n";
    assert_eq!(destinations(&format!("{defs}bui¦ld(\"/\")")), [2]);
    assert_eq!(destinations(&format!("{defs}bui¦ld(42)")), [2]);
}

#[test]
fn index_writes_match_the_rhs_against_specialized_restrictions() {
    let defs = "class Buffer(T)
  def []=(range : Range, value : T); end
  def []=(i : Int, n : Int, value : T); end
  def []=(i : Int, n : Int, values : Array(T)); end
  def [](i : Int, n : Int); end
end
def test(xs : Buffer(String))\n";
    for (expr, line) in [
        ("xs¦[0, 2] = \"x\"", 2),
        ("xs¦[0, 2] = [\"x\"]", 3),
        ("xs¦[0, 2]", 4),
    ] {
        assert_eq!(
            destinations(&format!("{defs}{expr}\nend")),
            [line],
            "{expr}"
        );
    }
}

#[test]
fn overloads_consider_each_possible_argument_without_unrelated_targets() {
    let defs = "def pick(x : Int32) : String; end
def pick(x : String) : Bool; end
def pick(x : Bool) : Symbol; end
def pick(x : Nil) : Char; end
def pick(x) : Float32; end\n";
    for (ty, lines, expected) in [
        ("String | Int32", vec![0, 1], "Bool | String"),
        ("String?", vec![1, 3], "Bool | Char"),
        (
            "String | Int32 | Bool",
            vec![0, 1, 2],
            "Bool | String | Symbol",
        ),
        ("Int32 | Char", vec![0, 4], "Float32 | String"),
    ] {
        let code = format!("{defs}def read(v : {ty})\n answer = pick(v)\n answer\nend");
        assert_eq!(
            destinations(&code.replace("= pick", "= pi¦ck")),
            lines,
            "{ty}"
        );
        assert_eq!(labels(&hints(&code)), ["x:"]);
        let hover = run(
            &mut Server::default(),
            "hover",
            &code.replace("\n answer\n", "\n ¦answer\n"),
        );
        assert_eq!(
            hover["contents"]["value"],
            format!("answer : {expected}"),
            "{ty}"
        );
    }
}

#[test]
fn partial_dispatch_keeps_matched_types_and_open_arms() {
    let defs = "def pick(key : Int32) : String; end\ndef pick(index : String) : Bool; end\n";
    for missing in ["unknown", "true"] {
        let src = format!(
            "{defs}def test(a : Bool)\n value = a ? 1 : {missing}\n result = pick(value)\n ¦result\nend"
        );
        assert_eq!(
            run(&mut Server::default(), "hover", &src)["contents"]["value"],
            "result : ~String",
            "{missing}"
        );
    }
    let src = format!("{defs}def test(a : String | Int32)\n pick(a)\nend");
    assert!(hints(&src).as_array().unwrap().is_empty());
}

#[test]
fn unions_in_restrictions_accept_nested_types_and_prefer_exact_overloads() {
    let defs = "def key(v); end\ndef key(v : Array(String) | Array(Int32) | Nil); end\ndef key(v : Array(Int32)); end\n";
    for (expr, line) in [("[\"a\"]", 1), ("[1]", 2), ("nil", 1), ("true", 0)] {
        assert_eq!(
            destinations(&format!("{defs}ke¦y({expr})")),
            [line],
            "{expr}"
        );
    }
    let defs = "def key(v : Symbol); end\ndef key(v : Int32 | String); end\n";
    let help = signature(&format!(
        "{defs}def test(v : String | Int32)\n key(v¦)\nend"
    ));
    assert_eq!(help["activeSignature"], 1);
}

#[test]
fn dispatch_retains_named_argument_mapping_for_multiple_unions() {
    let defs = "def join(x : Int32, y : String) : Bool; end
def join(x : String, y : String) : Int64; end
def join(x : Int32, y : Nil) : Symbol; end
def join(x : String, y : Nil) : String; end
def join(x : Int32, y : Int32) : UInt8; end\n";
    let src = format!(
        "{defs}def read(a : Int32 | String, b : String?)\n answer = join(y: b, x: a)\n answer\nend"
    );
    assert_eq!(
        destinations(&src.replace("= join", "= joi¦n")),
        [0, 1, 2, 3]
    );
    let hover = run(
        &mut Server::default(),
        "hover",
        &src.replace("\n answer\n", "\n ¦answer\n"),
    );
    assert_eq!(
        hover["contents"]["value"],
        "answer : Bool | Int64 | String | Symbol"
    );
}

#[test]
fn forwarded_results_only_include_arguments_routed_to_that_overload() {
    for (first, other, expected) in [
        (
            "def pick(x : Int32); x; end",
            "def pick(x : String); false; end",
            "Bool | Int32",
        ),
        (
            "def pick(x : Int32); false; end",
            "def pick(x); x; end",
            "Bool | String",
        ),
        (
            "def pick(x : String); :ok; end",
            "def pick(x); x; end",
            "Int32 | Symbol",
        ),
        (
            "def pick(x : String); :ok; end",
            "def pick(x : T) : Array(T) forall T; [x]; end",
            "Array(Int32) | Symbol",
        ),
    ] {
        let src = format!(
            "{first}\n{other}\ndef read(value : String | Int32)\n y = pick(value)\n ¦y\nend"
        );
        assert_eq!(
            run(&mut Server::default(), "hover", &src)["contents"]["value"],
            format!("y : {expected}"),
            "{first}"
        );
    }
}

#[test]
fn an_unbound_type_argument_leaves_other_restrictions_intact() {
    let src = "class Box(T)\n def read : T | Nil | String; end\nend\ndef test(box : Box)\n x = box.read\n ¦x\nend";
    assert_eq!(
        run(&mut Server::default(), "hover", src)["contents"]["value"],
        "x : ~String?"
    );
}

#[test]
fn alternative_types_can_match_parent_and_included_module_restrictions() {
    let src = "module Tags; end\nclass Base; end\nclass A < Base; end\nclass B; include Tags; end\n\
    def pick(x : Base); 1; end\ndef pick(x : Tags); true; end\ndef pick(x); false; end\n\
    def read(value : A | B)\n y = pick(value)\n ¦y\nend";
    assert_eq!(
        destinations(&src.replace('¦', "").replace("= pick", "= pi¦ck")),
        [4, 5]
    );
    assert_eq!(
        run(&mut Server::default(), "hover", src)["contents"]["value"],
        "y : Bool | Int32"
    );
}

#[test]
fn common_unrestricted_slots_do_not_erase_evidence_from_other_arguments() {
    let candidates = |defs: &str, args: &str| {
        let src = format!("{defs}\nfi¦nd({args})");
        run(&mut Server::default(), "definition", &src)
    };
    let defs = "def find(x, context); end\ndef find(x : String, context); end";
    for args in [r#""hello", 1"#, r#"context: true, x: "hello""#] {
        let hits = candidates(defs, args);
        assert_eq!(hits.as_array().unwrap().len(), 1, "{hits}");
        assert_eq!(hits[0]["range"]["start"]["line"], 1);
    }
    let unknown = candidates(defs, "unknown, 1");
    assert_eq!(unknown.as_array().unwrap().len(), 2, "{unknown}");
    let split = "def find(x : String, y, ctx); end\ndef find(x, y : Int32, ctx); end";
    let both = candidates(split, r#""hello", 1, true"#);
    assert_eq!(both.as_array().unwrap().len(), 2, "{both}");
}

#[test]
fn a_single_string_labels_a_literal_block_without_a_parameter_hint() {
    let source = r#"
def task(title, priority = 0, &); yield; end
def record(message); end
task "build" do
  record("started")
end
task("test") { record("done") }
task("deploy", 2) { nil }
task(42) { nil }
task("forward", &callback)
record("finished")
"#;
    assert_eq!(
        labels(&hints(source)),
        [
            "message:",
            "message:",
            "title:",
            "priority:",
            "title:",
            "title:",
            "message:"
        ]
    );
}
