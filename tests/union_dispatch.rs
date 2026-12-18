use microlite::Server;
use serde_json::{Value, json};

fn query(server: &mut Server, method: &str, line: usize, character: usize) -> Value {
    let reply = server.request(json!({"id":1,"method":format!("textDocument/{method}"),
        "params":{"textDocument":{"uri":"file:///main.cr"},"position":{ "line":line, "character":character },
            "range":{"start":{"line":line,"character":0},"end":{"line":line+1,"character":0}}}
    })).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn open(server: &mut Server, src: &str) {
    server.request(
        json!({"method":"textDocument/didOpen", "params":{"textDocument":{
            "uri":"file:///main.cr","text":src,"version":1}
        }}),
    );
}

#[test]
fn twenty_four_independent_unions_reject_impossible_targets_and_restrict_the_fallback() {
    let names = (0..24).map(|i| format!("x{i}")).collect::<Vec<_>>();
    let params = names
        .iter()
        .map(|n| format!("{n} : Int32 | String"))
        .collect::<Vec<_>>();
    let tail = names[1..].join(", ");
    let src = format!(
        "def choose(x0 : Int32, {tail}); :specific; end
def choose(x0 : Bool, {tail}); true; end
def choose(x0, {tail}); x0; end
def unused({})
  result = choose({})
  result
end",
        params.join(", "),
        names.join(", ")
    );
    let mut server = Server::default();
    open(&mut server, &src);
    let targets = query(&mut server, "definition", 4, 13);
    let lines: Vec<_> = targets
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    assert_eq!(lines, [0, 2]);
    let hover = query(&mut server, "hover", 5, 3);
    assert_eq!(hover["contents"]["value"], "result : String | Symbol");
    let hints = query(&mut server, "inlayHint", 4, 0);
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint["label"] == ": String | Symbol"),
        "{hints}"
    );
}

#[test]
fn missing_rows_remain_partial_and_unsaved_overloads_invalidate_coverage() {
    let mut server = Server::default();
    let src = "def pick(x : Int32, y); 1; end
def pick(x : String, y : Bool); :ok; end
def unused(a : Int32 | String, b : Bool?)
  result = pick(y: b, x: a)
  result
end";
    open(&mut server, src);
    for (version, suffix, expected) in [
        (1, "", "~(Int32 | Symbol)"),
        (
            2,
            "\ndef pick(x : String, y : Nil); true; end",
            "Bool | Int32 | Symbol",
        ),
        (3, "", "~(Int32 | Symbol)"),
    ] {
        if version > 1 {
            server.request(json!({"method":"textDocument/didChange","params":{
                "textDocument":{"uri":"file:///main.cr","version":version},
                "contentChanges":[{"text":format!("{src}{suffix}")}]
            }}));
        }
        let hover = query(&mut server, "hover", 4, 3);
        assert_eq!(hover["contents"]["value"], format!("result : {expected}"));
    }
}

#[test]
fn unknown_branches_only_add_uncertainty_to_reachable_results() {
    let mut server = Server::default();
    open(
        &mut server,
        "def pick(x : String); :ok; end
def pick(x : Bool); 1; end
def unused(flag : Bool)
  arg = flag ? \"text\" : missing
  result = pick(arg)
  result
end",
    );
    let hover = query(&mut server, "hover", 5, 3);
    assert_eq!(hover["contents"]["value"], "result : ~Symbol");
}

#[test]
fn repeated_generic_variables_are_local_to_the_winning_arm() {
    for (left, right, expected) in [
        ("Int32", "String", "Bool"),
        ("Int32 | String", "String", "Bool | Symbol"),
        ("Int32 | String", "Float64 | Char", "Bool"),
        ("Int32 | String", "Int32 | String", "Bool | Symbol"),
    ] {
        let src = format!(
            "def pick(a : T, b : T) : Symbol forall T; :equal; end
def pick(*args) : Bool; false; end
def unused(a : {left}, b : {right})
  result = pick(a, b)
  result
end"
        );
        let mut server = Server::default();
        open(&mut server, &src);
        let hover = query(&mut server, "hover", 4, 3);
        assert_eq!(
            hover["contents"]["value"],
            format!("result : {expected}"),
            "{src}"
        );
    }
}

#[test]
fn weak_common_restrictions_do_not_resurrect_an_overridden_candidate() {
    let overloads = "def pick(x : Int32, y : Int); 1; end
def pick(x : Int, y : Int); :other; end
def pick(x, y); false; end";
    for (ty, expected) in [("Int32", "Int32"), ("Int32 | String", "Bool | Int32")] {
        let mut server = Server::default();
        open(
            &mut server,
            &format!("{overloads}\ndef unused(x : {ty})\n  result = pick(x, 1)\n  result\nend"),
        );
        assert_eq!(
            query(&mut server, "hover", 5, 4)["contents"]["value"],
            format!("result : {expected}")
        );
    }
}

#[test]
fn even_a_single_restriction_must_cover_the_actual_input() {
    for overload in ["", "def pick(x : Bool); :ok; end"] {
        let mut server = Server::default();
        open(
            &mut server,
            &format!(
                "def pick(x : Int32); :ok; end\n{overload}
def unused(x : Int32 | String)
  partial = pick(x)
  partial
  bad = pick(\"wrong\")
  bad
end"
            ),
        );
        assert_eq!(
            query(&mut server, "hover", 4, 3)["contents"]["value"],
            "partial : ~Symbol"
        );
        assert_eq!(
            query(&mut server, "hover", 6, 3)["contents"]["value"],
            "bad : _"
        );
    }
}

// 24 binary unions make 16,777,216 combinations, far past the dispatch
// budget. Keep both possible results, but mark them as partial.
#[test]
fn a_product_past_the_dispatch_budget_keeps_a_partial_result() {
    let names = (0..24).map(|i| format!("x{i}")).collect::<Vec<_>>();
    let params = |ty: &str| {
        names
            .iter()
            .map(|n| format!("{n} : {ty}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut server = Server::default();
    open(
        &mut server,
        &format!(
            "def choose({}); :specific; end
def choose(*args); true; end
def unused({})
  result = choose({})
  result
end",
            params("Int32"),
            params("Int32 | String"),
            names.join(", ")
        ),
    );
    assert_eq!(
        query(&mut server, "hover", 4, 3)["contents"]["value"],
        "result : ~(Bool | Symbol)"
    );
}

#[test]
fn hitting_the_comparison_budget_does_not_make_a_common_return_type_certain() {
    // 129 candidates and four positions exceed the pairwise work limit
    // even with no union in sight. Keep the shared hint as partial.
    let mut source = String::from("def pick(x : Int32, a, b, c) : Symbol; end\n");
    for i in 0..128 {
        source.push_str(&format!("def pick(x : Item{i}, a, b, c) : Symbol; end\n"));
    }
    source.push_str("result = pick(1, 2, 3, 4)\nresult");
    let mut server = Server::default();
    open(&mut server, &source);
    let result = query(&mut server, "hover", 130, 2);
    assert_eq!(result["contents"]["value"], "result : ~Symbol", "{result}");
}
