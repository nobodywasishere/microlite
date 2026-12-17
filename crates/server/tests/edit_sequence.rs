//! A warm language server must agree with one built only from the current
//! workspace. The second server never sees the edit history or old inputs.
use microlite_server::Server;
use serde_json::{Value, json};

const ROOT: &str = "file:///app";
const MAIN: &str = "file:///app/main.cr";
const CODE: &str = r#"require "./route"
macro install(file)
  {% if read_file?(file) %}
    def self.{{read_file(file).strip.id}} : Bool; true; end
  {% end %}
end
class Token
  install "member.txt"
end
box = Box.new
value = box.answer
Token.alpha
Token.beta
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

fn fresh(files: &[File], target: &str) -> Server {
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
    open(&mut s, MAIN, CODE, 1);
    for file in files {
        if let Some((text, version)) = file.overlay {
            open(&mut s, file.uri, text, version);
        }
    }
    s
}

fn request(s: &mut Server, method: &str, line: usize, character: usize) -> Value {
    rpc(
        s,
        &format!("textDocument/{method}"),
        json!({
            "textDocument":{"uri":MAIN},
            "position":{"line":line,"character":character},
            "context":{"includeDeclaration":true},
            "range":{"start":{"line":0,"character":0},"end":{"line":13,"character":0}}
        }),
    )
}

// Ticket IDs are server-local. Drive each server as a host would, including
// the replacement subscription after changing the active entrypoint.
fn settle(s: &mut Server, watch: &mut Option<u64>, input: Option<&str>) {
    request(s, "definition", 11, 7);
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

#[test]
fn edits_match_a_fresh_workspace_after_every_step() {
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
    ];
    let mut input = Some("alpha");
    let mut target = "stable";
    let mut warm = fresh(&files, target);
    assert_eq!(
        request(&mut warm, "definition", 10, 14)[0]["uri"],
        files[1].uri
    );
    let mut watch = None;
    let mut seed = 0x53ec_741bu32;
    for step in 1..=80 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let index = (seed >> 16) as usize % files.len();
        let variants = if index == 0 { ROUTES } else { BOXES };
        let text = variants[(seed >> 24) as usize % variants.len()];
        match (seed >> 8) % 10 {
            8 => {
                target = if target == "stable" { "next" } else { "stable" };
                rpc(
                    &mut warm,
                    "microlite/selectEntrypoint",
                    json!({"rootUri":ROOT,"name":target}),
                );
            }
            9 => {
                input = match input {
                    Some("alpha") => Some("beta"),
                    Some(_) => None,
                    None => Some("alpha"),
                }
            }
            op => files[index].edit(&mut warm, op, text, step),
        }

        let mut cold = fresh(&files, target);
        settle(&mut warm, &mut watch, input);
        settle(&mut cold, &mut None, input);
        let symbols = |s: &mut Server| rpc(s, "workspace/symbol", json!({"query":"answer"}));
        assert_eq!(
            symbols(&mut warm),
            symbols(&mut cold),
            "workspace symbols at step {step}"
        );
        for (method, line, col) in [
            ("definition", 10, 14),
            ("hover", 10, 14),
            ("references", 10, 14),
            ("completion", 10, 12),
            ("inlayHint", 0, 0),
            ("diagnostic", 0, 0),
            ("documentLink", 0, 0),
            ("definition", 11, 7),
            ("definition", 12, 7),
        ] {
            let got = request(&mut warm, method, line, col);
            if method == "definition" && line >= 11 {
                let member = if line == 11 { "alpha" } else { "beta" };
                assert_eq!(
                    !got.as_array().unwrap().is_empty(),
                    input == Some(member),
                    "generated {member} at step {step}"
                );
            }
            assert_eq!(
                got,
                request(&mut cold, method, line, col),
                "step {step} {method} at {line}:{col}, {files:?}, {target}, {input:?}"
            );
        }
    }
}
