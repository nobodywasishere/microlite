//! A warm language server must agree with one built only from the current
//! workspace. The second server never sees the edit history or old inputs.
use microlite_server::Server;
use serde_json::{Value, json};

const ROOT: &str = "file:///app";
const MAIN: &str = "file:///app/main.cr";
const CODE: &str = r#"require "./route"
require "./report"
class Report
  {% for method in @type.methods %}
    def self.reflect_{{method.name}}_{{method.args.size}}; end
  {% end %}
  {% if Box.has_method?(:answer) %}
    def self.has_answer; end
  {% end %}
  macro finished
    {% for method in @type.methods %}
      {% if method.accepts_block? %}
        def self.yields_{{method.name}}; end
      {% elsif method.args.size > 0 %}
        def self.default_{{method.args.first.default_value}}; end
      {% end %}
    {% end %}
  end
end
Report.reflect_read_1
macro install(file)
  {% if read_file?(file) %}
    def self.{{read_file(file).strip.id}} : Bool; true; end
  {% end %}
end
class Token
  install "member.txt"
end
Token.alpha
Token.beta
box = Box.new
value = box.answer
"#;

const ROUTES: &[&str] = &[
    r#"{% if flag?(:preview) && compare_versions(Crystal::VERSION, "1.23.0") >= 0 %}
  require "./other"
{% else %}
  require "./box"
{% end %}"#,
    r#"require "./other""#,
    r#"require "./box""#,
];
const BOXES: &[&str] = &[
    "class Box\n  def answer : Int32; 42; end\nend",
    "class Box\n  def answer : String; \"ok\"; end\nend",
    "class Box\n  def different : Bool; false; end\nend",
];

// Keep the reflected method in a separate file so a signature edit can
// leave the consumer and its generated completion list cached.
const REPORTS: &[&str] = &[
    "class Report; def read(count = 1); end; end",
    "class Report; def read(count = 2); end; end",
    "class Report; def read(count); end; end",
    "class Report; def read; end; end",
    "class Report; def fetch(count = 1); end; end",
    "class Report; def read(count = 1, &block); end; end",
];

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let mut reply = s
        .request(json!({"method":method,"id":1,"params":params}))
        .unwrap();
    assert!(reply.get("error").is_none(), "{method}: {reply}");
    reply["result"].take()
}

fn open(s: &mut Server, uri: &str, text: &str, version: u32) {
    rpc(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"text":text,"version":version}}),
    );
}

#[derive(Debug)]
struct File {
    uri: &'static str,
    disk: Option<&'static str>,
    overlay: Option<(&'static str, u32)>,
}

impl File {
    fn publish(&self, s: &mut Server) {
        rpc(
            s,
            "microlite/file",
            json!({"uri":self.uri,"text":self.disk}),
        );
    }

    fn edit(&mut self, s: &mut Server, op: u32, text: &'static str, version: u32) {
        match op {
            0..=2 => {
                if self.overlay.replace((text, version)).is_some() {
                    rpc(
                        s,
                        "textDocument/didChange",
                        json!({
                            "textDocument":{"uri":self.uri,"version":version},
                            "contentChanges":[{"text":text}]
                        }),
                    );
                } else {
                    open(s, self.uri, text, version);
                }
            }
            3 => {
                self.overlay = None;
                rpc(
                    s,
                    "textDocument/didClose",
                    json!({"textDocument":{"uri":self.uri}}),
                );
            }
            _ => {
                self.disk = match op {
                    4 => None,
                    5 => Some(self.overlay.map_or(text, |(value, _)| value)),
                    _ => Some(text),
                };
                self.publish(s);
            }
        }
    }
}

fn fresh(files: &[File], target: &str, text: &str, version: u32) -> Server {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":ROOT,"microlite":{
            "entrypoints":[
                {"name":"stable","path":"main.cr","crystalVersion":"1.22.0"},
                {"name":"next","path":"main.cr","crystalVersion":"1.23.0","flags":["preview"]}
            ], "activeEntrypoint":target
        }}]}),
    );
    for file in files {
        if file.disk.is_some() {
            file.publish(&mut s);
        }
    }
    open(&mut s, MAIN, text, version);
    for file in files {
        if let Some((text, version)) = file.overlay {
            open(&mut s, file.uri, text, version);
        }
    }
    s
}

fn after(text: &str, anchor: &str) -> Value {
    let end = text
        .find(anchor)
        .unwrap_or_else(|| panic!("missing {anchor:?} in {text}"))
        + anchor.len();
    let head = &text[..end];
    let col = head.rsplit('\n').next().unwrap().encode_utf16().count();
    json!({"line":head.matches('\n').count(),"character":col})
}

fn request(s: &mut Server, text: &str, method: &str, anchor: &str) -> Value {
    rpc(
        s,
        &format!("textDocument/{method}"),
        json!({
            "textDocument":{"uri":MAIN},
            "position":after(text, anchor),
            "context":{"includeDeclaration":true},
            "range":{"start":after(text,""),"end":after(text,text)}
        }),
    )
}

// Ticket IDs are server-local. Drive each server as a host would, including
// the replacement subscription after changing the active entrypoint.
fn settle(s: &mut Server, text: &str, watch: &mut Option<u64>, input: Option<&str>) {
    request(s, text, "definition", "Token.a");
    let jobs = rpc(s, "microlite/macroRequests", Value::Null);
    for job in jobs.as_array().unwrap() {
        assert_eq!(job["uri"], "file:///app/member.txt");
        let ticket = job["ticket"].as_u64().unwrap();
        match job["kind"].as_str().unwrap() {
            "read" => *watch = Some(ticket),
            "drop" if *watch == Some(ticket) => *watch = None,
            "drop" => (),
            _ => panic!("unexpected input {job}"),
        }
    }
    let ticket = watch.expect("active macro read");
    let state = if input.is_none() { "missing" } else { "file" };
    rpc(
        s,
        "microlite/macroInput",
        json!({"ticket":ticket,"state":state,"text":input}),
    );
}

#[derive(Clone, Copy, Debug)]
enum Edit {
    File(usize, u32, &'static str),
    Main(&'static str),
    Shift,
    Target,
    Input,
}

fn edits(mut seed: u32, steps: usize) -> Vec<Edit> {
    (0..steps)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            match (seed >> 8) % 16 {
                8 => Edit::Target,
                9 => Edit::Input,
                10 => Edit::Shift,
                11 => Edit::Main("box."),
                12 => Edit::Main("box.answer."),
                13 => Edit::Main("box.ans"),
                14 => Edit::Main("box.different"),
                15 => Edit::Main("box.answer"),
                op => {
                    let index = (seed >> 16) as usize % 4;
                    let variants = [ROUTES, BOXES, BOXES, REPORTS][index];
                    Edit::File(index, op, variants[(seed >> 24) as usize % variants.len()])
                }
            }
        })
        .collect()
}

fn replay(edits: &[Edit]) -> Result<(), (&'static str, usize, String)> {
    let mut files = [
        File {
            uri: "file:///app/route.cr",
            disk: Some(ROUTES[0]),
            overlay: None,
        },
        File {
            uri: "file:///app/box.cr",
            disk: Some(BOXES[0]),
            overlay: None,
        },
        File {
            uri: "file:///app/other.cr",
            disk: Some(BOXES[1]),
            overlay: None,
        },
        File {
            uri: "file:///app/report.cr",
            disk: Some(REPORTS[0]),
            overlay: None,
        },
    ];
    let mut input = Some("alpha");
    let mut target = "stable";
    let mut text = CODE.to_owned();
    let mut version = 1;
    let mut warm = fresh(&files, target, &text, version);
    assert_eq!(
        request(&mut warm, &text, "definition", "box.an")[0]["uri"],
        files[1].uri
    );
    let members = request(&mut warm, &text, "completion", "Report.");
    for name in ["reflect_read_1", "default_1", "has_answer"] {
        assert!(
            members
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["label"] == name),
            "{name}: {members}"
        );
    }
    let mut watch = None;
    for (step, &edit) in edits.iter().enumerate() {
        match edit {
            Edit::File(index, op, body) => files[index].edit(&mut warm, op, body, step as u32 + 1),
            Edit::Target => {
                target = if target == "stable" { "next" } else { "stable" };
                rpc(
                    &mut warm,
                    "microlite/selectEntrypoint",
                    json!({"rootUri":ROOT,"name":target}),
                );
            }
            Edit::Input => {
                input = match input {
                    Some("alpha") => Some("beta"),
                    Some(_) => None,
                    None => Some("alpha"),
                }
            }
            Edit::Main(_) | Edit::Shift => {
                // The extension applies a range edit to its own buffer. Full
                // sync sends the resulting text and Document::replace finds
                // the minimal UTF-8 edit, including for a bare trailing dot.
                let prefix = r#"# 🧪
def local_answer
  {% if flag?(:preview) %}
    42
  {% else %}
    false
  {% end %}
end
sample = local_answer
"#;
                match edit {
                    Edit::Main(expr) => {
                        let at = text.rfind("box.").unwrap();
                        text.replace_range(at..text.len() - 1, expr);
                    }
                    _ if text.starts_with(prefix) => text.replace_range(..prefix.len(), ""),
                    _ => text.insert_str(0, prefix),
                }
                version += 1;
                rpc(
                    &mut warm,
                    "textDocument/didChange",
                    json!({
                        "textDocument":{"uri":MAIN,"version":version},
                        "contentChanges":[{"text":text}]
                    }),
                );
            }
        }
        let mut cold = fresh(&files, target, &text, version);
        settle(&mut warm, &text, &mut watch, input);
        settle(&mut cold, &text, &mut None, input);
        let symbols = |s: &mut Server| rpc(s, "workspace/symbol", json!({"query":"answer"}));
        if symbols(&mut warm) != symbols(&mut cold) {
            return Err(("workspace/symbol", step, text));
        }
        let expr = text.trim_end().rsplit_once("value = ").unwrap().1;
        let method_anchor = match expr {
            "box." => "value = bo",
            "box.different" => "box.d",
            _ => "box.a",
        };
        let local = if text.contains("sample = ") {
            "sample = local_a"
        } else {
            "value = bo"
        };
        for (method, anchor) in [
            ("definition", method_anchor),
            ("hover", method_anchor),
            ("hover", local),
            ("references", method_anchor),
            ("completion", expr),
            ("completion", "box."),
            ("completion", "Report."),
            ("inlayHint", ""),
            ("diagnostic", ""),
            ("documentLink", ""),
            ("definition", "Token.alpha"),
            ("definition", "Token.beta"),
        ] {
            let got = request(&mut warm, &text, method, anchor);
            if let Some(member) = anchor.strip_prefix("Token.")
                && got.as_array().unwrap().is_empty() == (input == Some(member))
            {
                return Err((
                    "generated member",
                    step,
                    format!("{member} with input {input:?}: {got}"),
                ));
            }
            let expected = request(&mut cold, &text, method, anchor);
            if got != expected {
                return Err((
                    method,
                    step,
                    format!("{anchor:?} in {text}\nwarm {got}\nfresh {expected}"),
                ));
            }
        }
    }
    Ok(())
}

// On failure, discard the unexecuted suffix and remove any single edit
// whose absence still reproduces the same failing query.
fn shrink(mut edits: Vec<Edit>, method: &str) -> Vec<Edit> {
    let mut i = 0;
    while i < edits.len() {
        let mut trial = edits.clone();
        trial.remove(i);
        if let Err((failed, step, _)) = replay(&trial)
            && failed == method
        {
            trial.truncate(step + 1);
            edits = trial;
            i = 0;
        } else {
            i += 1;
        }
    }
    edits
}

#[test]
fn edits_match_a_fresh_workspace_after_every_step() {
    let setting =
        |key, default| std::env::var(key).map_or(default, |s| s.parse::<usize>().unwrap());
    let steps = setting("EDIT_STEPS", 80);
    let seeds = setting("EDIT_SEEDS", 1);
    assert!(steps > 0 && seeds > 0);
    let base = std::env::var("EDIT_SEED_BASE").map_or(0x53ec_741b, |s| {
        u32::from_str_radix(s.strip_prefix("0x").unwrap_or(&s), 16)
            .expect("EDIT_SEED_BASE must be a hexadecimal u32")
    });
    for i in 0..seeds {
        let seed = base.wrapping_add(i as u32);
        eprintln!("EDIT_SEED_BASE={base:08x} seed={seed:08x} EDIT_STEPS={steps}");
        let edits = edits(seed, steps);
        if let Err((method, step, details)) = replay(&edits) {
            let minimal = shrink(edits[..=step].to_vec(), method);
            panic!(
                "{method} at seed {seed:#x}, step {}\n{details}\n{minimal:#?}",
                step + 1
            );
        }
    }
}
