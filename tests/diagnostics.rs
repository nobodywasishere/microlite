//! Exercise pull diagnostics and quick fixes over the same protocol as the editor.
use microlite::{DocumentExt, Server, document::Document};
use serde_json::{Value, json};

const CR: &str = "file:///app/example.cr";
const ECR: &str = "file:///app/example.html.ecr";

fn open(uri: &str, source: &str) -> Server {
    let mut s = Server::default();
    s.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri, "version":1, "text":source
        }}}),
    );
    s
}

fn change(s: &mut Server, uri: &str, version: u32, source: &str) {
    s.request(json!({"method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":version}, "contentChanges":[{"text":source}]
    }}));
}

fn range(line: u32, start: u32, end: u32) -> Value {
    json!({"start":{"line":line, "character":start},"end":{"line":line, "character":end}})
}

fn query(s: &mut Server, uri: &str, method: &str, mut params: Value) -> Value {
    params["textDocument"] = json!({"uri":uri});
    let mut reply = s
        .request(json!({"id":1,"method":format!("textDocument/{method}"),"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].take()
}

fn report(s: &mut Server, uri: &str) -> Vec<Value> {
    let r = query(s, uri, "diagnostic", json!({}));
    assert_eq!(r["kind"], "full");
    r["items"].as_array().unwrap().clone()
}

fn actions(s: &mut Server, uri: &str, diagnostic: &Value) -> Value {
    query(
        s,
        uri,
        "codeAction",
        json!({"range":diagnostic["range"],"context":{"diagnostics":[diagnostic],"only":["quickfix"]}}),
    )
}

#[test]
fn advertises_pull_reports_and_quick_fixes() {
    let mut s = Server::default();
    let response = s
        .request(json!({"id":1, "method":"initialize", "params":{}}))
        .unwrap();
    let capabilities = &response["result"]["capabilities"];
    assert_eq!(
        capabilities["diagnosticProvider"]["workspaceDiagnostics"],
        false
    );
    assert_eq!(
        capabilities["codeActionProvider"]["codeActionKinds"],
        json!(["quickfix"])
    );
}

#[test]
fn recovered_dots_stay_visible_and_edits_clear_them_without_saving() {
    let mut s = open(CR, "def f\r\n  \"🤩\".\r\nend\r\n");
    let first = report(&mut s, CR);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["range"], range(1, 6, 7));
    assert_eq!(first[0]["severity"], 1);
    assert_eq!(first[0]["source"], "Microlite");
    assert_eq!(first[0]["code"], "missing-method");
    assert_eq!(actions(&mut s, CR, &first[0]), json!([]));

    // Before recovery the trailing dot consumes the next keyword as a call.
    change(&mut s, CR, 2, "if ok\n  item.\nelse\n  other\nend");
    assert_eq!(report(&mut s, CR)[0]["range"], range(1, 6, 7));
    change(&mut s, CR, 3, "if ok\n  item.name\nelse\n  other\nend");
    change(&mut s, CR, 2, "item.");
    assert!(report(&mut s, CR).is_empty());
    change(&mut s, CR, 4, "item.");
    assert_eq!(report(&mut s, CR)[0]["range"], range(0, 4, 5));
}

#[test]
fn incomplete_expressions_and_collections_never_offer_guessed_values_or_types() {
    for (source, code) in [
        ("Foo::", "missing-constant"),
        ("1 +", "missing-expression"),
        ("x =", "missing-expression"),
        ("def f\n  x =\nend", "missing-expression"),
        ("if ok\n  x +\nend", "missing-expression"),
        ("foo do |x|\n  a =\nend", "missing-expression"),
        ("x = []", "empty-collection"),
        ("{}", "empty-collection"),
        ("x = [] of", "missing-type"),
        ("x = {} of", "missing-type"),
        ("x = {} of String", "missing-type"),
        ("x = {} of String =>", "missing-type"),
        ("foo [] of\nbar", "missing-type"),
        ("x = {} of String =>\ny = 1", "missing-type"),
        ("end", "unexpected-end"),
        ("def foo(x", "missing-token"), // Inserting ')' alone still leaves a broken block.
    ] {
        let mut s = open(CR, source);
        let items = report(&mut s, CR);
        assert_eq!(items.len(), 1, "{source}: {items:?}");
        assert_eq!(items[0]["code"], code, "{source}: {items:?}");
        assert_eq!(actions(&mut s, CR, &items[0]), json!([]), "{source}");
    }
}

#[test]
fn typed_collections_split_across_lines_report_nothing() {
    for source in [
        "x = [] of Int32",
        "x = {} of String => Int32",
        "x = {} of\n  String =>\n  Int32",
        "x = [1] of Int32",
    ] {
        let mut s = open(CR, source);
        assert_eq!(
            report(&mut s, CR),
            Vec::<serde_json::Value>::new(),
            "{source}"
        );
    }
}

#[test]
fn unfinished_collection_types_name_what_is_missing() {
    for (source, marked, message) in [
        ("x = [] of", "of", "Expected a type after 'of'"),
        ("x = {} of", "of", "Expected a type after 'of'"),
        (
            "x = {} of String",
            "String",
            "Expected '=>' and a value type after the key type",
        ),
        (
            "x = {} of Array(String) # key",
            "Array(String)",
            "Expected '=>' and a value type after the key type",
        ),
        ("x = {} of String =>", "=>", "Expected a type after '=>'"),
        (
            "x = foo({} of Int32 =>\ny = 1",
            "=>",
            "Expected a type after '=>'",
        ),
    ] {
        let mut s = open(CR, source);
        let items = report(&mut s, CR);
        assert_eq!(items.len(), 1, "{source}: {items:?}");
        let start = source.rfind(marked).unwrap() as u32;
        assert_eq!(items[0]["message"], message, "{source}");
        assert_eq!(items[0]["range"]["start"]["character"], start, "{source}");
        assert_eq!(
            items[0]["range"]["end"]["character"],
            start + marked.len() as u32,
            "{source}"
        );
    }
    // Other syntax errors on a line that mentions `of` keep their own report.
    for source in [
        "x = [] of Int32 +",
        "x = {} of String => Int32 +",
        "proof = 1 +",
        "x = [] of +",
        "x = {} of +",
        "x = ) # {} of String",
        "puts \"{} of String\"; x = )",
        "x = ) # [] of",
        "x = {} of Int32 => String; puts \"{} of String\"; )",
    ] {
        let mut s = open(CR, source);
        let items = report(&mut s, CR);
        assert!(
            items.iter().all(|i| i["code"] != "missing-type"),
            "{source}: {items:?}"
        );
    }
}

#[test]
fn duplicate_names_are_local_to_their_list_and_pinpoint_the_second_occurrence() {
    for (source, name) in [
        ("def f(x, x); end", "x"),
        ("def f(@x, x); end", "x"),
        ("def f(left x, right x); end", "x"),
        ("def f(public_name x, public_name y); end", "public_name"),
        ("def f(x, *x); end", "x"),
        ("def f(x, &x); end", "x"),
        ("items.each { |x, x| 0 }", "x"),
        ("->(x : String, x : Int32) { 1 }", "x"),
        ("call(\"x\": 1, x: 2)", "x"),
        ("{x: 1, x: 2}", "x"),
    ] {
        let mut s = open(CR, source);
        let items = report(&mut s, CR);
        assert_eq!(items.len(), 1, "{source}: {items:?}");
        let start = source.rfind(name).unwrap() as u32;
        assert_eq!(items[0]["code"], "duplicate-name");
        assert_eq!(
            items[0]["range"],
            range(0, start, start + name.len() as u32),
            "{source}"
        );
        assert_eq!(actions(&mut s, CR, &items[0]), json!([]));
    }
}

#[test]
fn valid_crystal_dynamic_calls_and_template_text_stay_quiet() {
    for (uri, source) in [
        (CR, "x = [] of String\ny = {} of String => Int32"),
        (CR, "value.\n  transform(1)"),
        (CR, "def end; end\nself.end"),
        (CR, "x = \"foo.\" # Foo::\n1.."),
        (CR, "def f(a x, x y); end\ndef f(x); end"),
        (CR, "f(x: g(x: 1), y: 2)"),
        (CR, "items.each { |_, _| next }"),
        (CR, "def uncalled(x)\n  x.macro_generated(foo: 1)\nend"),
        (ECR, "🍋 <p>foo.</p> <%% bad( %><%# bad( %><% # x. %>"),
        (ECR, "<% case x %><% when 1 %>a<% else %>b<% end %>"),
        (
            ECR,
            "<% select %><% when ch.receive %><%= channel %><% end %>",
        ),
        (ECR, "<% if x %>🤩<%-= x.name -%><% end %>"),
    ] {
        assert_eq!(
            report(&mut open(uri, source), uri),
            Vec::<Value>::new(),
            "{source}"
        );
    }
}

#[test]
fn quick_fixes_round_trip_in_utf16_without_mutating_the_buffer() {
    for (uri, source, expected) in [
        (CR, "foo(", "foo()"),
        (CR, "foo(1", "foo(1)"),
        (CR, "def f\n  foo(1\nend", "def f\n  foo(1)\nend"),
        (CR, "foo(\"🤩\"\r\n", "foo(\"🤩\")\r\n"),
        (CR, "foo(1]", "foo(1)"),
        (CR, "foo(1))", "foo(1)"),
        (CR, "[1, 2", "[1, 2]"),
        (CR, "{:a => 1", "{:a => 1}"),
        (CR, "v = \"yes", "v = \"yes\""),
        (CR, "def unused\n  1", "def unused\n  1\nend"),
        (CR, "  if ok\r\n    x\r\n", "  if ok\r\n    x\r\n  end\r\n"),
        (
            CR,
            "class Test\n  def f; end\n",
            "class Test\n  def f; end\nend\n",
        ),
        (ECR, "🌈 <%= value", "🌈 <%= value%>"),
        (ECR, "🌍 <%-= f(1 -%>✨", "🌍 <%-= f(1) -%>✨"),
        (ECR, "<%= \"😄%>🌈", "<%= \"😄\"%>🌈"),
        (ECR, "<% if x %>ok", "<% if x %>ok<% end %>"),
    ] {
        let mut s = open(uri, "");
        change(&mut s, uri, 12, source);
        let items = report(&mut s, uri);
        assert_eq!(items.len(), 1, "{source}: {items:?}");
        let choices = actions(&mut s, uri, &items[0]);
        assert_eq!(choices.as_array().unwrap().len(), 1, "{source}: {items:?}");
        let choice = &choices[0];
        assert_eq!(choice["kind"], "quickfix");
        assert_eq!(choice["diagnostics"], json!(items));
        let changes = &choice["edit"]["documentChanges"];
        assert_eq!(changes.as_array().unwrap().len(), 1);
        assert_eq!(changes[0]["textDocument"], json!({"uri":uri,"version":12}));
        let edits = changes[0]["edits"].as_array().unwrap();
        assert_eq!(edits.len(), 1);
        let edit = &edits[0];
        let doc = Document::new(&mut microlite::parser(), source.into(), 12);
        let start = doc.offset(&edit["range"]["start"]).unwrap();
        let end = doc.offset(&edit["range"]["end"]).unwrap();
        let mut patched = source.to_owned();
        patched.replace_range(start..end, edit["newText"].as_str().unwrap());
        assert_eq!(patched, expected, "{source}");
        assert_eq!(report(&mut s, uri), items);
        change(&mut s, uri, 13, &patched);
        assert!(report(&mut s, uri).is_empty(), "{patched}");
        let params = json!({"range":range(0,0,0),"context":{"diagnostics":items}});
        assert_eq!(query(&mut s, uri, "codeAction", params), json!([]));
    }
}

#[test]
fn fixes_are_range_scoped_and_never_cross_template_boundaries() {
    let mut s = open(ECR, "🌍<%= a(1 %> <%= b(2 %>");
    let items = report(&mut s, ECR);
    assert_eq!(items.len(), 2);
    for (i, col) in [9, 20].into_iter().enumerate() {
        let region = range(0, col, col);
        assert_eq!(items[i]["range"], region);
        let choices = actions(&mut s, ECR, &items[i]);
        assert_eq!(choices.as_array().unwrap().len(), 1);
        assert_eq!(
            choices[0]["edit"]["documentChanges"][0]["edits"][0]["range"],
            region
        );
    }
    for (region, only) in [(range(0, 0, 2), "quickfix"), (range(0, 9, 9), "refactor")] {
        let params = json!({"range":region, "context":{"diagnostics":[], "only":[only]}});
        assert_eq!(query(&mut s, ECR, "codeAction", params), json!([]));
    }
    change(&mut s, ECR, 2, "🌍<%= a. %><%= K:: %>");
    let items = report(&mut s, ECR);
    assert_eq!(items[0]["code"], "missing-method");
    assert_eq!(items[0]["range"], range(0, 7, 8));
    assert_eq!(items[1]["code"], "missing-constant");
}

#[test]
fn invalid_ranges_and_closed_buffers_do_not_produce_edits() {
    let mut s = open(CR, "foo(\"🦊\"");
    for region in [range(0, 6, 7), range(0, 7, 1), range(0, 10, 11)] {
        let reply = s
            .request(json!({"id":1,"method":"textDocument/codeAction","params":{
                "textDocument":{"uri":CR},"range":region, "context":{"diagnostics":[]}
            }}))
            .unwrap();
        assert_eq!(reply["error"]["code"], -32602);
    }
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":CR}}}));
    for method in ["diagnostic", "codeAction"] {
        let reply = s
            .request(
                json!({"id":1,"method":format!("textDocument/{method}"),"params":{
                    "textDocument":{"uri":CR},"range":range(0, 0, 1)
                }}),
            )
            .unwrap();
        assert_eq!(reply["error"]["code"], -32602);
    }
}

#[test]
fn diagnostics_are_bounded_on_repeated_errors() {
    let mut s = open(ECR, &"<%= x. %>".repeat(200));
    let items = report(&mut s, ECR);
    assert_eq!(items.len(), 64);
    assert!(items.iter().all(|item| item["code"] == "missing-method"));
}

#[test]
fn mixed_line_endings_survive_unsaved_edits_in_crystal_and_ecr() {
    for (uri, prefix, broken, fixed, at) in [
        (CR, "# 🍂", "f(\"💎\"", "f(\"💎\")", 6),
        (ECR, "🍂", "🎈<%= f(\"💎\" %>", "🎈<%= f(\"💎\") %>", 12),
    ] {
        let mut s = open(uri, "");
        for (i, sep) in ["\r", "\r\n", "\n", "\r"].into_iter().enumerate() {
            let version = 2 + 2 * i as u32;
            let text = format!("{prefix}\r\n{sep}{broken}\n");
            change(&mut s, uri, version, &text);
            let items = report(&mut s, uri);
            assert_eq!(items.len(), 1, "{text:?} {items:?}");
            assert_eq!(items[0]["range"], range(2, at, at));
            let choices = actions(&mut s, uri, &items[0]);
            let edit = &choices[0]["edit"]["documentChanges"][0]["edits"][0];
            assert_eq!(edit["range"], items[0]["range"]);
            assert_eq!(edit["newText"], ")");
            let text = format!("{prefix}\r\n{sep}{fixed}\n");
            change(&mut s, uri, version + 1, &text);
            assert!(report(&mut s, uri).is_empty(), "{text:?}");
        }
    }
}

#[test]
fn an_unfinished_crlf_keeps_the_fix_at_the_next_line_start() {
    let mut s = open(CR, "def display(input : String)\r");
    let issue = &report(&mut s, CR)[0];
    let choices = actions(&mut s, CR, issue);
    let edit = &choices[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["range"], range(1, 0, 0));
    assert_eq!(edit["newText"], "end\r");
}

#[test]
fn unexpected_tokens_after_a_crlf_start_on_the_new_line() {
    let mut s = open(CR, "def f\r\n  x\r\n%>end");
    let issues = report(&mut s, CR);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["range"], range(2, 0, 2));
    assert_eq!(actions(&mut s, CR, &issues[0]), json!([]));
}

#[test]
fn unfinished_member_conditions_keep_real_diagnostics_and_close_before_the_next_statement() {
    let mut s = open(CR, "if q.\n\nfoo = 1");
    let issues = report(&mut s, CR);
    assert_eq!(issues.len(), 2, "{issues:?}");
    assert_eq!(issues[0]["code"], "missing-token");
    assert_eq!(issues[1]["code"], "missing-method");
    assert_eq!(issues[1]["range"], range(0, 4, 5));
    change(&mut s, CR, 2, "if q.\nend\nfoo = 1");
    let issues = report(&mut s, CR);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0]["code"], "missing-method");

    change(
        &mut s,
        CR,
        3,
        "def f(q)\r\n  if q.ti\r\n\r\n  foo = 1\r\nend\r\n",
    );
    let issues = report(&mut s, CR);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0]["code"], "missing-token");
    let fixes = actions(&mut s, CR, &issues[0]);
    let edit = &fixes[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["range"], range(1, 9, 9), "{fixes}");
    assert_eq!(edit["newText"], "\r\n  end");
    change(
        &mut s,
        CR,
        4,
        "def f(q)\r\n  if q.title\r\n  end\r\n  foo = 1\r\nend\r\n",
    );
    assert!(report(&mut s, CR).is_empty());
}

#[test]
fn argument_order_and_labels_pinpoint_the_invalid_argument() {
    for (text, token, code) in [
        ("f(x: 1, 42)", "42", "invalid-argument"),
        ("f(1, x: 1, **opts)", "**opts", "invalid-argument"),
        ("f(**opts, *xs)", "*xs", "invalid-argument"),
        ("f **opts, out x", "out x", "invalid-argument"),
        ("@[A(x: 1, 42)]", "42", "invalid-argument"),
        ("def f; yield(x: 1); end", "x: 1", "invalid-argument"),
        ("f(\"\": 1)", "\"\"", "empty-name"),
        ("{x: 1, \"\": 2}", "\"\"", "empty-name"),
        ("Foo(\"\": Int32)", "\"\"", "empty-name"),
        ("Foo(x: X, x: Y)", "x", "duplicate-name"),
        ("Foo({x: X, x: Y})", "x", "duplicate-name"),
        ("f(\"_\": 1, \"_\": 2)", "\"_\"", "duplicate-name"),
    ] {
        let items = report(&mut open(CR, text), CR);
        assert_eq!(items.len(), 1, "{text}: {items:?}");
        let at = text.rfind(token).unwrap() as u32;
        assert_eq!(items[0]["code"], code, "{text}");
        assert_eq!(
            items[0]["range"],
            range(0, at, at + token.len() as u32),
            "{text}"
        );
    }
}

#[test]
fn argument_checks_preserve_valid_splats_blocks_comments_and_type_lists() {
    for text in [
        "f(x, *xs, **opts, **rest, k: v, &block)",
        "f(**args, &.to_s)",
        "f(k: 1, # more\n v: 2, &.foo)",
        "def f; yield({x: 1}); end",
        "f(x: g(1, **opts), y: {x: 2})",
        "Foo(x: T, y: T)",
        "Hash(T, T)",
        "Foo({x: X, y: X})",
        "def f(y x, x y); end",
        "items.each { |_, _| next }",
    ] {
        assert!(report(&mut open(CR, text), CR).is_empty(), "{text}");
    }
    let mut s = open(ECR, "🍋<%= f(a: 1, 99) %>");
    assert_eq!(report(&mut s, ECR)[0]["range"], range(0, 14, 16));
    change(&mut s, ECR, 2, "🍋<%= f(99, a: 1) %>");
    assert!(report(&mut s, ECR).is_empty());
}

#[test]
fn assignment_arity_requires_explicit_values_and_accounts_for_splats() {
    for text in [
        "a, b = 1, 2, 3",
        "a, b, c = 1, 2",
        "*a, b, c, d = 1, 2",
        "a, *b, c, *d = values",
    ] {
        let items = report(&mut open(CR, text), CR);
        assert_eq!(items.len(), 1, "{text}");
        assert_eq!(items[0]["code"], "invalid-assignment", "{text}");
    }
    for text in [
        "a, b = values",
        "a, b = {1, 2}",
        "a, *b, c = 1, 2",
        "a, *b = 1, 2, 3",
        "a, b = 1, 2",
        "a = b = 1",
    ] {
        assert!(report(&mut open(CR, text), CR).is_empty(), "{text}");
    }
}

#[test]
fn line_leading_commas_distinguish_continuations_and_block_parameters() {
    for text in [
        "[1\n,2]",
        "{1, 2\n,3}",
        "{1 => 2\n,3 => 4}",
        "f(1\r\n,2)",
        "f(x: 1\n,y: 2)",
        "def f(a\n,b); end",
        "class C(T\n,U); end",
        "Foo(X\n,Y)",
    ] {
        let items = report(&mut open(CR, text), CR);
        assert_eq!(items.len(), 1, "{text}");
        assert_eq!(items[0]["code"], "misplaced-comma", "{text}");
        assert_eq!(items[0]["range"], range(1, 0, 1));
    }
    for text in [
        "[1,\n2]",
        "f(x: 1,\n y: 2)",
        "[1\\\n,2]",
        "items.each { |a\n,b| a }",
    ] {
        assert!(report(&mut open(CR, text), CR).is_empty(), "{text}");
    }
}

#[test]
fn integer_diagnostics_and_inference_share_the_same_signed_and_radix_boundaries() {
    for (literal, ty) in [
        ("-128_i8", Some("Int8")),
        ("-129_i8", None),
        ("128i8", None),
        ("0xff_u8", Some("UInt8")),
        ("0x100_u8", None),
        ("-1_u16", None),
        ("0o200_i8", None),
        ("0b1111_1111_u8", Some("UInt8")),
        ("-2147483648", Some("Int32")),
        ("2147483648", Some("Int64")),
        ("9_223_372_036_854_775_808", Some("UInt64")),
        ("-9223372036854775809", None),
        ("18446744073709551616", None),
        (
            "-170141183460469231731687303715884105728_i128",
            Some("Int128"),
        ),
        (
            "340282366920938463463374607431768211455_u128",
            Some("UInt128"),
        ),
        ("340282366920938463463374607431768211456_u128", None),
        ("0x", None),
    ] {
        let doc = Document::new(&mut microlite::parser(), literal.to_owned(), 1);
        let node = doc.tree.root_node().named_child(0).unwrap();
        assert_eq!(
            microlite::index::literal_spelling(&doc, node),
            ty,
            "{literal}"
        );
        let items = report(&mut open(CR, literal), CR);
        assert_eq!(
            items.len(),
            usize::from(ty.is_none()),
            "{literal}: {items:?}"
        );
        if ty.is_none() {
            assert_eq!(items[0]["code"], "invalid-integer", "{literal}");
            assert_eq!(items[0]["range"], range(0, 0, literal.len() as u32));
        }
    }
}

#[test]
fn branch_diagnostics_distinguish_repeated_constants_from_repeatable_calls() {
    for literal in [
        "nil", "true", "1", "'a'", ":key", "Int32", "\"word\"", "{1, 2}", "/a/",
    ] {
        let text = format!("case x; when {literal}, false; 1; when {literal}; 2; end");
        let items = report(&mut open(CR, &text), CR);
        assert_eq!(items.len(), 1, "{text}: {items:?}");
        assert_eq!(items[0]["code"], "duplicate-branch", "{text}");
        let at = text.rfind(literal).unwrap() as u32;
        assert_eq!(items[0]["range"], range(0, at, at + literal.len() as u32));
    }
    for text in [
        "case x; when f(); when f(); end",
        "case x; when \"#{next_item}\"; when \"#{next_item}\"; end",
        "case x; when {foo, 1}; when {foo, 1}; end",
        "case {x, y}; when {_, .even?}; end",
        "case x; when {*ys}; end",
        "case x; when 1; case y; when 1; end; end",
        "select; when value = c.receive; when c.send(1); end",
    ] {
        assert!(report(&mut open(CR, text), CR).is_empty(), "{text}");
    }
}

#[test]
fn case_patterns_match_the_subject_and_select_requires_a_call() {
    for text in [
        "case {x, y}; when {1}; end",
        "case {x, y}; when {1, 2}, {3}; end",
        "case {*xs}; when {1}; end",
        "case {x}; when {*ys}; end",
        "case; when .foo?; end",
    ] {
        let items = report(&mut open(CR, text), CR);
        assert_eq!(items.len(), 1, "{text}");
        assert_eq!(items[0]["code"], "invalid-case", "{text}");
    }
    let items = report(&mut open(CR, "select\nwhen 1\n2\nend"), CR);
    assert_eq!(items[0]["code"], "invalid-select");
    assert_eq!(items[0]["range"], range(1, 5, 6));
}

#[test]
fn a_dot_edited_before_an_existing_body_reports_the_hole_during_completion() {
    for body in ["q = q.cut", "q.cut", "work"] {
        for newline in ["\n", "\r\n"] {
            let text = |op: &str| {
                format!("class Item\n  def ready?; true; end\n  def cut; self; end\nend\ndef f(q : Item)\n  if q{op}\n    {body}\n  end\nend").replace('\n', newline)
            };
            let mut s = open(CR, &text(""));
            change(&mut s, CR, 2, &text("."));
            let before = report(&mut s, CR);
            assert_eq!(before.len(), 1, "{body}: {before:?}");
            assert_eq!(before[0]["code"], "missing-method");
            assert_eq!(before[0]["range"], range(5, 6, 7));
            let items = query(
                &mut s,
                CR,
                "completion",
                json!({"position":{"line":5,"character":7}}),
            );
            assert!(
                items
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["label"] == "ready?"),
                "{items}"
            );
            assert_eq!(report(&mut s, CR), before);
            change(&mut s, CR, 3, &text(".ready?"));
            assert!(report(&mut s, CR).is_empty());
            change(&mut s, CR, 4, &text("."));
            assert_eq!(report(&mut s, CR), before);
        }
    }
}

#[test]
fn valid_multiline_conditions_are_not_syntax_errors() {
    let text = "if q.\n  ready?\n  act\nend";
    let mut s = open(CR, text);
    assert!(report(&mut s, CR).is_empty());
    change(&mut s, CR, 2, "if other.\n  ready?\n  act\nend");
    assert!(report(&mut s, CR).is_empty());
    change(&mut s, CR, 3, "if q.\n  ready?\n  react\nend");
    assert!(report(&mut s, CR).is_empty());
}
