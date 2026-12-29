//! Moving between files of different programs reuses parked expansions.
//! Every answer must match a server that never saw another program or edit.
use microlite_server::{InputState, MacroAction, Server};
use serde_json::{Value, json};

const ROOT: &str = "file:///app";

// Two production roots and a spec suite share these files, but each program
// reopens Shared differently before the macros reflect on it.
const FILES: [(&str, &[&str]); 5] = [
    (
        "file:///app/src/shared.cr",
        &[
            "class Shared\n  def value(n = 1); 1; end\nend\nresult = Shared.new.value\nresult\n",
            "class Shared\n  def value(n = 1); true; end\nend\nresult = Shared.new.value\nresult\n",
            "# moved\nclass Shared\n  def value(n = 1); 1; end\nend\nresult = Shared.new.value\nresult\n",
            "class Shared\n  def value; 1; end\n  def extra; 2; end\nend\nresult = Shared.new.value\nresult\n",
        ],
    ),
    (
        "file:///app/src/first.cr",
        &[
            "require \"./shared\"\nrequire \"./reflect\"\nclass Shared; def only_first; :a; end; end\nresult = Report.show_value\nresult\nReport.show_only_first\nReport.alpha\n",
            "require \"./shared\"\nrequire \"./reflect\"\nclass Shared; def renamed; :a; end; end\nresult = Report.show_value\nresult\nReport.show_only_first\nReport.alpha\n",
            "require \"./shared\"\nclass Report; def self.show_value; 1.5; end; end\nresult = Report.show_value\nresult\nReport.show_only_first\nReport.alpha\n",
        ],
    ),
    (
        "file:///app/src/second.cr",
        &[
            "require \"./shared\"\nrequire \"./reflect\"\nclass Shared; def only_second; :b; end; end\nresult = Report.show_only_second\nresult\nReport.show_value\nReport.beta\n",
            "require \"./reflect\"\nrequire \"./shared\"\nresult = Report.show_only_second\nresult\nReport.show_value\nReport.beta\n",
        ],
    ),
    (
        "file:///app/src/reflect.cr",
        &[
            "class Report\n  macro finished\n    {% for m in Shared.methods %}\n      def self.show_{{m.name}}; {{m.args.size}}; end\n    {% end %}\n    {% if read_file?(\"names.txt\") %}\n      def self.{{read_file(\"names.txt\").strip.id}}; true; end\n    {% end %}\n  end\nend\nresult = 1\nresult\n",
            "class Report\n  macro finished\n    {% for m in Shared.methods %}\n      def self.show_{{m.name}}; \"text\"; end\n    {% end %}\n  end\nend\nresult = 1\nresult\n",
        ],
    ),
    (
        "file:///app/spec/shared_spec.cr",
        &[
            "require \"../src/first\"\nclass Shared; def only_spec; 1; end; end\nresult = Report.show_only_spec\nresult\nReport.show_only_first\nReport.alpha\n",
            "require \"../src/second\"\nclass Shared; def only_spec; 1; end; end\nresult = Report.show_only_spec\nresult\nReport.show_only_second\nReport.alpha\n",
        ],
    ),
];

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let mut reply = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    // A refused rename must be refused for the same reason.
    if reply.get("error").is_some() {
        reply["error"].take()
    } else {
        reply["result"].take()
    }
}

#[derive(Clone, Copy)]
struct State {
    disk: usize,
    open: Option<usize>,
}

struct Workspace {
    files: [State; FILES.len()],
    input: Option<&'static str>,
}

fn open(s: &mut Server, uri: &str, text: &str, version: usize) {
    rpc(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"version":version,"text":text}}),
    );
}

impl Workspace {
    // Queries need an open buffer. Opening the saved bytes changes nothing.
    fn fresh(&self) -> Server {
        let mut s = Server::default();
        rpc(
            &mut s,
            "initialize",
            json!({"workspaceFolders":[{"uri":ROOT}]}),
        );
        for ((uri, texts), state) in FILES.iter().zip(&self.files) {
            s.index_source(uri, Some(texts[state.disk]), None);
        }
        for ((uri, texts), state) in FILES.iter().zip(&self.files) {
            if let Some(text) = state.open {
                open(&mut s, uri, texts[text], 1);
            }
        }
        s
    }

    fn text(&self, file: usize) -> &'static str {
        let state = self.files[file];
        FILES[file].1[state.open.unwrap_or(state.disk)]
    }
}

/// Answer reads until the macros have every input they asked for.
fn settle(s: &mut Server, uri: &str, watch: &mut Option<u64>, input: Option<&str>) {
    loop {
        rpc(
            s,
            "textDocument/hover",
            json!({"textDocument":{"uri":uri},"position":{"line":0,"character":0}}),
        );
        for request in s.macro_requests() {
            match request.action {
                MacroAction::Read => *watch = Some(request.ticket),
                MacroAction::Drop if *watch == Some(request.ticket) => *watch = None,
                _ => {}
            }
        }
        let state = if input.is_some() {
            InputState::File
        } else {
            InputState::Missing
        };
        if !watch.is_some_and(|ticket| s.macro_input(ticket, state, input)) {
            break;
        }
    }
}

fn answers(s: &mut Server, uri: &str, text: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let mut ask = |method: &str, extra: Value, at: usize| {
        let before = &text[..at];
        let line = before.matches('\n').count();
        let character = at - before.rfind('\n').map_or(0, |i| i + 1);
        let mut params = json!({"textDocument":{"uri":uri},
            "position":{"line":line,"character":character},
            "range":{"start":{"line":0,"character":0},"end":{"line":line,"character":character}}});
        for (key, value) in extra.as_object().into_iter().flatten() {
            params[key] = value.clone();
        }
        let label = format!("{method} at {line}:{character}");
        let mut answer = rpc(s, &format!("textDocument/{method}"), params);
        // Both servers hold the same text under different version numbers.
        for change in answer
            .get_mut("documentChanges")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            change["textDocument"]["version"].take();
        }
        out.push((label, answer));
    };
    let result = text.rfind("\nresult\n").unwrap() + 2;
    ask("hover", json!({}), result);
    ask("inlayHint", json!({}), text.len());
    for (at, _) in text.match_indices("Report.") {
        let member = at + "Report.".len();
        ask("definition", json!({}), member + 1);
        ask("completion", json!({}), member);
    }
    if let Some(at) = text.find("def value") {
        ask("definition", json!({}), at + 5);
        ask(
            "references",
            json!({"context":{"includeDeclaration":true}}),
            at + 5,
        );
        ask("prepareRename", json!({}), at + 5);
        ask("rename", json!({"newName":"other"}), at + 5);
    }
    ask("diagnostic", json!({}), 0);
    out
}

fn replay(mut seed: u32, steps: usize) {
    let mut random = move |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 12) as usize % n
    };
    let mut state = Workspace {
        files: [State {
            disk: 0,
            open: Some(0),
        }; FILES.len()],
        input: Some("alpha"),
    };
    let mut warm = state.fresh();
    let mut watch = None;
    for step in 0..steps {
        let file = random(FILES.len());
        let (uri, texts) = FILES[file];
        let next = random(texts.len());
        let op = random(10);
        match op {
            // Move between files without changing anything.
            0..=3 => {}
            4..=6 => {
                state.files[file].open = Some(next);
                rpc(
                    &mut warm,
                    "textDocument/didChange",
                    json!({"textDocument":{"uri":uri,"version":step + 2},
                        "contentChanges":[{"text":texts[next]}]}),
                );
            }
            7 => {
                // Save, close and reopen the same bytes.
                state.files[file].disk = state.files[file].open.unwrap();
                warm.index_source(uri, Some(state.text(file)), None);
                rpc(
                    &mut warm,
                    "textDocument/didClose",
                    json!({"textDocument":{"uri":uri}}),
                );
                open(&mut warm, uri, state.text(file), step + 2);
            }
            8 => {
                // Another program changes this file behind the open buffer.
                state.files[file].disk = next;
                warm.index_source(uri, Some(texts[next]), None);
            }
            _ => state.input = [None, Some("alpha"), Some("beta")][random(3)],
        }
        for _ in 0..2 {
            let file = random(FILES.len());
            let (uri, text) = (FILES[file].0, state.text(file));
            let mut cold = state.fresh();
            settle(&mut warm, uri, &mut watch, state.input);
            settle(&mut cold, uri, &mut None, state.input);
            let expected = answers(&mut cold, uri, text);
            for ((label, got), (_, want)) in answers(&mut warm, uri, text).iter().zip(&expected) {
                assert_eq!(got, want, "step {step} op {op}: {label} in {uri}\n{text}");
            }
        }
    }
}

#[test]
fn switching_programs_matches_a_fresh_server_after_every_edit() {
    let setting = |name, default| {
        std::env::var(name).map_or(default, |s: String| s.parse().expect("a positive integer"))
    };
    let steps = setting("EDIT_STEPS", 60);
    let base = std::env::var("EDIT_SEED_BASE").map_or(0x1d87_2b41, |s| {
        u32::from_str_radix(&s, 16).expect("EDIT_SEED_BASE must be a hexadecimal u32")
    });
    for i in 0..setting("EDIT_SEEDS", 2) as u32 {
        let seed = base.wrapping_add(i.wrapping_mul(0x9e37_79b9));
        eprintln!("seed={seed:08x} EDIT_STEPS={steps}");
        replay(seed, steps);
    }
}

const A: &str = "file:///app/src/a.cr";
const B: &str = "file:///app/src/b.cr";
const SHARED: &str = "file:///app/src/shared.cr";

fn workspace(files: &[(&str, &str)], overlay: Option<(&str, &str)>) -> Server {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":ROOT}]}),
    );
    for &(uri, src) in files {
        s.index_source(uri, Some(src), None);
    }
    for &(uri, src) in files {
        let text = overlay
            .filter(|(u, _)| *u == uri)
            .map_or(src, |(_, text)| text);
        open(&mut s, uri, text, 1);
    }
    s
}

fn edit(s: &mut Server, uri: &str, text: &str, version: u32) {
    rpc(
        s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}),
    );
}

fn query(s: &mut Server, feature: &str, uri: &str, line: usize, character: usize) -> Value {
    rpc(
        s,
        &format!("textDocument/{feature}"),
        json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}}),
    )
}

fn hover(s: &mut Server, uri: &str, line: usize) -> Value {
    query(s, "hover", uri, line, 2)["contents"]["value"].clone()
}

#[test]
fn type_comment_preserves_the_evaluated_rhs_of_a_macro_begin_constant() {
    let src = r#"# Old docs
module Test
  {% begin %}
    {% value = 42 %}
    FOO = {{ value }}
  {% end %}
end
answer = Test::FOO
answer"#;
    let after = src.replace("Old docs", "New docs");
    let files = [(A, src)];
    let mut warm = workspace(&files, None);
    assert_eq!(hover(&mut warm, A, 8), "answer : Int32");
    let mut fresh = workspace(&files, Some((A, &after)));
    assert_eq!(hover(&mut fresh, A, 8), "answer : Int32");
    edit(&mut warm, A, &after, 2);
    assert_eq!(hover(&mut warm, A, 8), "answer : Int32");
    edit(&mut warm, A, src, 3);
    assert_eq!(hover(&mut warm, A, 8), "answer : Int32");
}

fn member_docs(member: &str, reader: &str) {
    // The file provides macros, but only a member comment changes.
    let shared = format!("macro unrelated; 1; end\nclass Example\n  # 1\n  {member}\nend\n");
    let after = shared.replace("# 1", "# true");
    let a = format!("require \"./shared\"\nanswer = {{{{ {reader}.id }}}}\nanswer");
    let b = "require \"./shared\"\nanswer = :second\nanswer";
    let files = [(SHARED, shared.as_str()), (A, a.as_str()), (B, b)];
    let mut warm = workspace(&files, None);
    assert_eq!(hover(&mut warm, A, 2), "answer : Int32");
    assert_eq!(hover(&mut warm, B, 2), "answer : Symbol");
    edit(&mut warm, SHARED, &after, 2);
    let mut fresh = workspace(&files, Some((SHARED, &after)));
    assert_eq!(hover(&mut fresh, A, 2), "answer : Bool");
    assert_eq!(hover(&mut warm, A, 2), hover(&mut fresh, A, 2));
}

#[test]
fn parked_program_rereads_method_docs_in_an_inline_macro() {
    member_docs("def value; end", "Example.methods.first.doc");
}

#[test]
fn parked_program_rereads_field_docs_in_an_inline_macro() {
    member_docs("@value : Int32", "Example.instance_vars.first.doc");
}

#[test]
fn moving_a_generated_finished_hook_updates_its_line_dependent_method() {
    let src = r#"macro install
  macro finished
    def self.line_\{{ __LINE__ }}; true; end
  end
end
module App
  {% if true %}install{% end %}
end
App.line_8
App.line_9
"#;
    let after = src.replace("module App", "# docs\nmodule App");
    // Count definitions for the old and new generated names respectively.
    let defs = |s: &mut Server, line| {
        [line, line + 1].map(|i| query(s, "definition", A, i, 6).as_array().unwrap().len())
    };
    // Replacing seven spaces by "# docs" plus a newline moves the hook
    // to a different line without changing its byte offset.
    for padding in ["", "       "] {
        let before = src.replace("module App", &format!("{padding}module App"));
        let files = [(A, before.as_str())];
        let mut warm = workspace(&files, None);
        assert_eq!(defs(&mut warm, 8), [1, 0]);
        edit(&mut warm, A, &after, 2);
        let mut fresh = workspace(&files, Some((A, &after)));
        assert_eq!(defs(&mut fresh, 9), [0, 1]);
        assert_eq!(defs(&mut warm, 9), defs(&mut fresh, 9));
    }
}

#[test]
fn alternate_replay_never_mixes_real_and_withheld_inputs() {
    let shared = r#"class State
  {% if file_exists?("src/flag.cr") %}def first; end{% end %}
end
Phantom.new"#;
    let b = r#"require "./shared"
class State
  {% if file_exists?("src/flag.cr") %}def second; end{% end %}
end
{% if State.has_method?(:first) && !State.has_method?(:second) %}
  class Phantom; end
{% end %}
{% if true %}class OldName; end{% end %}"#;
    let after = b.replace("OldName", "NewName");
    let files = [
        (SHARED, shared),
        (A, "require \"./shared\""),
        (B, b),
        ("file:///app/src/flag.cr", "# exists"),
    ];
    let mut warm = workspace(&files, None);
    // Activate B with both guards satisfied, then park it by switching to A.
    hover(&mut warm, B, 1);
    hover(&mut warm, A, 0);
    // Re-expand just B through navigation from shared.cr. An expansion
    // using the same inputs for both files can never define Phantom.
    edit(&mut warm, B, &after, 2);
    let mut fresh = workspace(&files, Some((B, &after)));
    let defs = |s: &mut Server| query(s, "definition", SHARED, 3, 1);
    assert_eq!(defs(&mut fresh), json!([]));
    assert_eq!(defs(&mut warm), json!([]));
}
