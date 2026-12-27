//! Drive the CLI and LSP through the Cargo-built executable.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use url::Url;

const MICROLITE: &str = env!("CARGO_BIN_EXE_microlite");
const SOURCE: &str = "require \"./user\"\r\ndef unused(x : User)\r\n  x.name\r\nend\r\n";
const USER: &str = "class User\n  def name : String\n    \"hello\"\n  end\nend\n";

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "microlite test 💎 {}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn uri(&self, file: &str) -> String {
        Url::from_file_path(self.0.join(file)).unwrap().into()
    }

    fn write(&self, file: &str, contents: impl AsRef<[u8]>) -> String {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        self.uri(file)
    }

    fn inspect(&self, pos: &str) -> Value {
        self.inspect_with(
            pos,
            Command::new(MICROLITE).env("MICROLITE_STDLIB_PATH", self.0.join("absent")),
        )
    }

    fn inspect_with(&self, pos: &str, command: &mut Command) -> Value {
        let output = command
            .current_dir(&self.0)
            .args(["inspect", pos])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Client {
    child: Child,
    replies: mpsc::Receiver<Value>,
    next_id: u32,
}

impl Client {
    fn start() -> Self {
        Self::start_with(&mut Command::new(MICROLITE))
    }

    fn start_with(command: &mut Command) -> Self {
        let mut child = command
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            while input.read_line(&mut line).unwrap() > 0 {
                let n: usize = line
                    .strip_prefix("Content-Length: ")
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                line.clear();
                input.read_line(&mut line).unwrap();
                assert_eq!(line, "\r\n");
                line.clear();
                let mut body = vec![0; n];
                input.read_exact(&mut body).unwrap();
                if tx.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            replies,
            next_id: 1,
        }
    }

    fn frame(&mut self, body: &str) {
        let input = self.child.stdin.as_mut().unwrap();
        write!(
            input,
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        ).unwrap();
    }

    fn recv(&self) -> Value {
        self.replies
            .recv_timeout(Duration::from_secs(5))
            .expect("no stdio reply")
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.frame(&json!({"jsonrpc":"2.0","method":method,"params":params}).to_string());
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.frame(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string());
        let mut reply = self.recv();
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["jsonrpc"], "2.0");
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].take()
    }

    fn init(mut params: Value) -> Self {
        if params.get("initializationOptions").is_none() {
            params["initializationOptions"] = json!({"stdlibPath":false});
        }
        let mut c = Self::start();
        let result = c.call("initialize", params);
        assert_eq!(result["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
        let capabilities = &result["capabilities"];
        assert_eq!(capabilities["textDocumentSync"], 1);
        assert!(capabilities.get("semanticTokensProvider").is_none());
        for key in [
            "definitionProvider",
            "hoverProvider",
            "documentSymbolProvider",
        ] {
            assert_eq!(capabilities[key], true);
        }
        assert!(capabilities["completionProvider"].is_object());
        c.notify("initialized", json!({}));
        c
    }

    fn open(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"text":text,"languageId":"crystal","version":1}}),
        );
    }

    fn change(&mut self, uri: &str, version: u32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}),
        );
    }

    fn close(&mut self, uri: &str) {
        self.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}));
    }

    fn at(&mut self, uri: &str, method: &str, line: u32, character: u32) -> Value {
        self.call(
            &format!("textDocument/{method}"),
            json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}}),
        )
    }

    fn watched(&mut self, uri: &str, kind: u8) {
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes":[{"uri":uri,"type":kind}]}),
        );
    }

    fn finish(mut self) {
        assert_eq!(self.call("shutdown", Value::Null), Value::Null);
        self.notify("exit", Value::Null);
        assert!(self.child.wait().unwrap().success());
        assert!(self.replies.try_recv().is_err());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn push_only_clients_receive_the_current_report_and_clear_on_edit_or_close() {
    let mut c = Client::start();
    let caps = c.call(
        "initialize",
        json!({
            "capabilities":{"textDocument":{"publishDiagnostics":{"versionSupport":true}}},
            "initializationOptions":{"stdlibPath":false}
        }),
    );
    assert!(caps["capabilities"].get("diagnosticProvider").is_none());
    c.notify("initialized", json!({}));
    let uri = "file:///app/input.cr";
    let broken = "\"💎\"; foo(1";
    c.open(uri, broken);
    let first = c.recv();
    let report = c.call(
        "textDocument/diagnostic",
        json!({"textDocument":{"uri":uri}}),
    );
    assert_eq!(report["items"][0]["code"], "missing-token");
    assert_eq!(
        report["items"][0]["range"]["start"]["character"],
        broken.encode_utf16().count()
    );
    assert_eq!(
        first,
        json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics",
        "params":{"uri":uri,"version":1,"diagnostics":report["items"]}})
    );

    // Ignored changes must not republish a stale version or clear valid errors.
    c.change(uri, 1, "ok");
    c.change(uri, 0, "ok");
    c.change("file:///app/closed.cr", 2, "foo.");
    c.notify(
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":2},
        "contentChanges":[{"range":{},"text":"ignored"}]}),
    );
    c.change(uri, 2, "foo(1)");
    let clear = json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics",
        "params":{"uri":uri,"version":2,"diagnostics":[]}});
    assert_eq!(c.recv(), clear);
    c.change(uri, 3, "foo.");
    let issue = c.recv();
    assert_eq!(issue["params"]["version"], 3);
    assert_eq!(issue["params"]["diagnostics"][0]["code"], "missing-method");
    c.close(uri);
    let mut closed = clear;
    closed["params"]["version"] = 3.into();
    assert_eq!(c.recv(), closed);
    c.close(uri);
    c.open(uri, broken);
    assert_eq!(c.recv(), first);
    c.finish();
}

#[test]
fn push_rechecks_open_dependents_after_indexing_overlay_changes_and_close() {
    let project = Project::new();
    let main = project.uri("main.cr");
    let source = "require \"./user\"\nprobe()";
    let required = "def probe(x : Int32); end";
    let fixed = "def probe; end";
    let user = project.write("user.cr", required);
    // Keep the lazy scan in flight when the document opens.
    for i in 0..128 {
        project.write(&format!("src/{i}.cr"), USER);
    }
    let mut c = Client::init(json!({"rootUri":project.uri(""),
        "capabilities":{"textDocument":{"publishDiagnostics":{"versionSupport":true}}}}));
    let report = |client: &Client, uri: &str, version: i64| {
        let msg = client.recv();
        assert_eq!(msg["method"], "textDocument/publishDiagnostics");
        assert_eq!(msg["params"]["uri"], uri, "{msg}");
        assert_eq!(msg["params"]["version"], version);
        msg["params"]["diagnostics"].clone()
    };
    c.open(&main, source);
    let first = report(&c, &main, 1);
    let issues = if first == json!([]) {
        report(&c, &main, 1)
    } else {
        first
    };
    assert_eq!(issues[0]["code"], "argument-count");

    c.open(&user, fixed);
    assert_eq!(report(&c, &user, 1), json!([]));
    assert_eq!(report(&c, &main, 1), json!([]));
    c.change(&user, 2, required);
    assert_eq!(report(&c, &user, 2), json!([]));
    assert_eq!(report(&c, &main, 1), issues);
    c.change(&user, 3, fixed);
    assert_eq!(report(&c, &user, 3), json!([]));
    assert_eq!(report(&c, &main, 1), json!([]));
    c.close(&user);
    assert_eq!(report(&c, &user, 3), json!([]));
    assert_eq!(report(&c, &main, 1), issues);

    project.write("user.cr", fixed);
    c.watched(&user, 2);
    assert_eq!(report(&c, &main, 1), json!([]));
    c.watched(&user, 2);
    c.close(&main);
    assert_eq!(report(&c, &main, 1), json!([]));
    c.finish();
}

#[test]
fn push_refreshes_after_entrypoint_switches_and_suppresses_unchanged_reports() {
    let project = Project::new();
    let main = project.uri("main.cr");
    project.write("one.cr", "require \"./main\"\ndef probe(x : Int32); end");
    project.write("two.cr", "require \"./main\"\ndef probe; end");
    project.write(
        ".microlite.json",
        json!({"entrypoints":[
            {"name":"one","path":"one.cr"}, {"name":"two","path":"two.cr"}
        ]})
        .to_string(),
    );
    let mut c = Client::init(json!({"rootUri":project.uri(""),
        "capabilities":{"textDocument":{"publishDiagnostics":{}}}}));
    c.open(&main, "probe()");
    let first = c.recv();
    assert_eq!(
        first["params"]["diagnostics"][0]["code"], "argument-count",
        "{first}"
    );
    for name in ["two", "one"] {
        assert_eq!(
            c.call(
                "microlite/selectEntrypoint",
                json!({"rootUri":project.uri(""),"name":name})
            ),
            true
        );
        let msg = c.recv();
        if name == "one" {
            assert_eq!(msg, first);
        } else {
            assert_eq!(msg["params"], json!({"uri":main,"diagnostics":[]}));
        }
    }
    c.watched(&project.uri("one.cr"), 2);
    assert!(matches!(
        c.replies.recv_timeout(Duration::from_millis(300)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    c.finish();
}

#[test]
fn pull_refresh_is_negotiated_coalesced_and_scoped_to_open_reports() {
    let project = Project::new();
    let other = Project::new();
    let main = project.uri("main.cr");
    let user = project.write("user.cr", "def probe(x : Int32); end");
    let unrelated = other.write("user.cr", "def probe; end");
    for refresh in [true, false] {
        let mut c = Client::init(json!({
            "workspaceFolders":[{"uri":project.uri("")},{"uri":other.uri("")}],
            "capabilities":{"textDocument":{"diagnostic":{},"publishDiagnostics":{}},
                "workspace":{"diagnostics":{"refreshSupport":refresh}}}
        }));
        c.open(&main, "require \"./user\"\nprobe()");
        let params = json!({"textDocument":{"uri":main}});
        let first = c.call("textDocument/diagnostic", params.clone());
        assert_eq!(first["items"][0]["code"], "argument-count", "{first}");
        c.watched(&unrelated, 2);
        assert!(c.replies.recv_timeout(Duration::from_millis(250)).is_err());
        c.open(&user, "def probe; end");
        c.change(&user, 2, "def probe; end\n");
        if refresh {
            let request = c.recv();
            assert_eq!(request["method"], "workspace/diagnostic/refresh");
            c.frame(&json!({"jsonrpc":"2.0","id":request["id"],"result":null}).to_string());
        }
        assert!(c.replies.recv_timeout(Duration::from_millis(250)).is_err());
        assert_eq!(
            c.call("textDocument/diagnostic", params)["items"],
            json!([])
        );
        c.close(&user);
        c.close(&main);
        c.finish();
    }
}

#[test]
fn unversioned_push_includes_templates_and_pull_clients_never_get_duplicates() {
    let uri = "file:///app/view.ecr";
    let mut push = Client::init(json!({"capabilities":{"textDocument":{"publishDiagnostics":{}}}}));
    push.open(uri, "<%= item");
    let msg = push.recv();
    assert_eq!(msg["method"], "textDocument/publishDiagnostics");
    assert_eq!(msg["params"]["uri"], uri);
    assert!(msg["params"].get("version").is_none());
    assert!(!msg["params"]["diagnostics"].as_array().unwrap().is_empty());
    push.close(uri);
    assert_eq!(push.recv()["params"], json!({"uri":uri,"diagnostics":[]}));
    push.finish();

    for caps in [
        json!({"diagnostic":{},"publishDiagnostics":{"versionSupport":true}}),
        json!({"diagnostic":{}}),
        json!({}),
    ] {
        let mut c = Client::init(json!({"capabilities":{"textDocument":caps}}));
        c.open(uri, "<%= item");
        let report = c.call(
            "textDocument/diagnostic",
            json!({"textDocument":{"uri":uri}}),
        );
        assert_eq!(report["items"], msg["params"]["diagnostics"]);
        c.change(uri, 2, "<%= item %>");
        c.close(uri);
        c.finish();
    }
}

#[test]
fn inspect_matches_stdio_across_a_shard_root_and_utf16_columns() {
    let project = Project::new();
    project.write("shard.yml", "name: example");
    let user = project.write("models/user+name @🚀.cr", USER);
    let source = "require \"../models/user+name @🚀\"\r\ndef unused(x : User)\r\n  \"💎\"; x.name\r\nend\r\n";
    let main = project.write("src/main.cr", source);
    let result = project.inspect("src/main.cr:3:11");
    assert_eq!(result["definition"][0]["uri"], user);
    assert_eq!(
        result["definition"][0]["range"]["start"],
        json!({"line":1,"character":6})
    );
    assert_eq!(result["hover"]["contents"]["value"], "def name : String");
    let mut client =
        Client::init(json!({"workspaceFolders":[{"uri":project.uri(""),"name":"shard"}]}));
    client.open(&main, source);
    for method in ["definition", "hover"] {
        assert_eq!(client.at(&main, method, 2, 10), result[method]);
    }
    client.finish();
}

#[test]
fn inspect_distinguishes_local_and_cross_file_definitions_without_a_shard() {
    let project = Project::new();
    let main = project.write("main.cr", SOURCE);
    let user = project.write("user.cr", USER);
    project.write("unrelated.cr", USER);
    let param = project.inspect("main.cr:3:3");
    assert_eq!(param["definition"][0]["uri"], main);
    assert_eq!(
        param["definition"][0]["range"]["start"],
        json!({"line":1,"character":11})
    );
    assert_eq!(param["hover"]["contents"]["value"], "x : User");
    let require = project.inspect("main.cr:1:12");
    assert_eq!(require["definition"][0]["uri"], user);
    let member = project.inspect("main.cr:3:6");
    assert_eq!(member["definition"].as_array().unwrap().len(), 1);
    assert_eq!(member["definition"][0]["uri"], user);
    let empty = project.inspect("main.cr:3:1");
    assert_eq!(empty, json!({"definition":[],"hover":null}));
}

#[test]
fn disk_edits_refresh_completion_and_definition_without_overriding_open_buffers() {
    let project = Project::new();
    let main = project.write("main.cr", SOURCE);
    let user = project.write("user.cr", USER);
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    c.open(&main, SOURCE);
    let first = c.at(&main, "definition", 2, 5);
    assert_eq!(first[0]["uri"], user);
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "name");
    let symbols = c.call(
        "textDocument/documentSymbol",
        json!({"textDocument":{"uri":main}}),
    );
    assert_eq!(symbols[0]["name"], "unused");

    project.write("user.cr", USER.replace("name", "saved"));
    c.watched(&user, 2);
    assert_eq!(c.at(&main, "definition", 2, 5), json!([]));
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "saved");
    c.open(&user, USER);
    c.change(&user, 3, &USER.replace("name", "overlay"));
    c.change(&user, 2, USER);
    project.write("user.cr", USER.replace("name", "changed"));
    c.watched(&user, 2);
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "overlay");
    c.close(&user);
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "changed");
    fs::remove_file(project.0.join("user.cr")).unwrap();
    c.watched(&user, 3);
    assert_eq!(c.at(&main, "completion", 2, 4), json!([]));
    project.write("user.cr", USER);
    c.watched(&user, 1);
    assert_eq!(c.at(&main, "definition", 2, 5), first);
    project.write("user.cr", [0xff]);
    c.watched(&user, 2);
    assert_eq!(c.at(&main, "definition", 2, 5), json!([]));
    c.finish();
}

#[test]
fn inspect_rejects_bad_locations_and_missing_files() {
    let project = Project::new();
    project.write("main.cr", "\"🚀\"\n");
    for arg in [
        ".:1:1",
        "main.cr:0:1",
        "main.cr:1:0",
        "main.cr:1:3",
        "main.cr:3:1",
        "main.cr::",
        "missing.cr:1:1",
    ] {
        let output = Command::new(MICROLITE)
            .env("MICROLITE_STDLIB_PATH", project.0.join("absent"))
            .current_dir(&project.0)
            .args(["inspect", arg])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{arg}");
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn invalid_json_does_not_desynchronize_a_framed_session() {
    let mut client = Client::init(json!({}));
    for (body, code) in [("{", -32700), ("{}", -32600)] {
        client.frame(body);
        let response = client.recv();
        assert_eq!(response["error"]["code"], code);
        assert_eq!(response.get("id"), Some(&Value::Null));
    }
    client.finish();
}

#[test]
fn invalid_or_truncated_framing_is_rejected_before_dispatch() {
    for input in [
        "Content-Length: 12\r\n",
        "Content-Length: 12\r\n\r\n{}",
        "Content-Length: 9999999999\r\n\r\n",
        "Content-Length: 5\r\nContent-Length: 2\r\n\r\n{}",
    ] {
        let mut child = Command::new(MICROLITE)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{input:?}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn workspace_folders_keep_same_named_models_separate_and_skip_ignored_files() {
    let project = Project::new();
    project.write("one/models/user.cr", USER);
    project.write("two/models/user.cr", USER.replace("name", "alias_name"));
    project.write("one/models/.git/ghost.cr", USER);
    project.write("one/models/node_modules/ghost.cr", USER);
    project.write("one/models/user.cr.bak", USER);
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        project.0.join("one/models"),
        project.0.join("one/models/loop"),
    )
    .unwrap();

    let mut c = Client::init(json!({"workspaceFolders":[
        {"name":"one", "uri":project.uri("one")},
        {"name":"two", "uri":project.uri("two")},
        {"name":"virtual", "uri":"untitled:untitled-1"}
    ]}));
    for (folder, name) in [("one", "name"), ("two", "alias_name")] {
        let main = project.uri(&format!("{folder}/main.cr"));
        let model = project.uri(&format!("{folder}/models/user.cr"));
        c.open(
            &main,
            &SOURCE
                .replace("./user", "./models/**")
                .replace("name", name),
        );
        let targets = c.at(&main, "definition", 0, 13);
        assert_eq!(targets.as_array().unwrap().len(), 1, "{targets}");
        assert_eq!(targets[0]["uri"], model);
        assert_eq!(c.at(&main, "definition", 2, 5)[0]["uri"], model);
        let members = c.at(&main, "completion", 2, 4);
        assert_eq!(members.as_array().unwrap().len(), 1);
        assert_eq!(members[0]["label"], name);
    }
    c.finish();
}

#[test]
fn nodoc_uses_the_nearest_shard_manifest_through_scans_and_watched_changes() {
    let project = Project::new();
    project.write("shard.yml", "name: app");
    let path = if cfg!(windows) {
        "packages/data/SHARD.YML"
    } else {
        "packages/data/shard.yml"
    };
    let manifest = project.write(path, "name: data");
    let file = project.write(
        "packages/data/src/user.cr",
        "class User\n # :nodoc:\n def hidden; end\n def visible; end\nend",
    );
    let client = project.uri("packages/data_tools/main.cr");
    let spec = project.uri("packages/data/spec/main.cr");
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    c.open(
        &client,
        &SOURCE
            .replace("./user", "../data/src/user")
            .replace("name", "hidden"),
    );
    c.open(&spec, &SOURCE.replace("./user", "../src/user"));
    let count = |c: &mut Client, uri| c.at(uri, "completion", 2, 4).as_array().unwrap().len();
    assert_eq!(count(&mut c, &client), 1);
    assert_eq!(count(&mut c, &spec), 2);
    assert_eq!(c.at(&client, "definition", 2, 6)[0]["uri"], file);

    fs::remove_file(project.0.join(path)).unwrap();
    c.watched(&manifest, 3);
    assert_eq!(count(&mut c, &client), 2);
    let lower = project.write("packages/data/shard.yml", "name: data");
    c.watched(&lower, 1);
    assert_eq!(count(&mut c, &client), 1);
    c.finish();
}

#[test]
fn editing_a_caller_to_a_bare_dot_preserves_the_following_method_and_undo() {
    let project = Project::new();
    let main = project.uri("main.cr");
    let user = project.write("user.cr", USER);
    let mut c = Client::init(json!({"rootUri":project.uri(""),"workspaceFolders":[]}));
    c.open(&main, SOURCE);
    let original = c.at(&main, "definition", 2, 6);
    assert_eq!(original[0]["uri"], user);
    let symbols = json!({"textDocument":{"uri":main}});
    let draft = format!(
        "{}def after\r\n  User.new.name\r\nend\r\n",
        SOURCE.replace("x.name", "x.").replace("unused", "draft")
    );
    c.change(&main, 2, &draft);
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "name");
    assert_eq!(c.at(&main, "definition", 5, 13), original);
    assert_eq!(
        c.at(&main, "hover", 5, 13)["contents"]["value"],
        "def name : String"
    );
    let outline = c.call("textDocument/documentSymbol", symbols.clone());
    assert_eq!(outline[0]["name"], "draft");
    assert_eq!(outline[1]["name"], "after");
    c.change(&main, 3, SOURCE);
    assert_eq!(c.at(&main, "definition", 2, 6), original);
    let outline = c.call("textDocument/documentSymbol", symbols);
    assert_eq!(outline.as_array().unwrap().len(), 1);
    assert_eq!(outline[0]["name"], "unused");
    c.finish();
}

#[test]
fn saving_and_discarding_files_without_a_watcher_restores_the_latest_disk_contents() {
    let project = Project::new();
    let main = project.uri("main.cr");
    let user = project.uri("user.cr");
    let mut c = Client::init(json!({"rootUri":null}));
    c.open(&main, SOURCE);
    assert_eq!(c.at(&main, "definition", 2, 6), json!([]));
    c.open(&user, USER);
    assert_eq!(c.at(&main, "definition", 2, 6)[0]["uri"], user);
    c.close(&user);
    assert_eq!(c.at(&main, "definition", 2, 6), json!([]));

    c.open(&user, USER);
    project.write("user.cr", USER);
    c.notify("textDocument/didSave", json!({"textDocument":{"uri":user}}));
    c.change(&user, 2, &USER.replace("name", "temporary"));
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "temporary");
    c.close(&user);
    assert_eq!(c.at(&main, "definition", 2, 6)[0]["uri"], user);

    c.open(&user, USER);
    fs::remove_file(project.0.join("user.cr")).unwrap();
    c.watched(&user, 3);
    assert_eq!(c.at(&main, "definition", 2, 6)[0]["uri"], user);
    c.close(&user);
    assert_eq!(c.at(&main, "definition", 2, 6), json!([]));
    c.finish();
}

#[test]
fn failed_requests_preserve_string_ids_and_the_last_good_document() {
    let mut c = Client::init(json!({}));
    let uri = "untitled:🔮";
    c.open(uri, "x = 42\nx\n");
    c.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri,"version":2},
            "contentChanges":[{"text":"bad", "range":{}}]
        }),
    );
    for (method, code) in [
        ("textDocument/hover", -32602),
        ("textDocument/semanticTokens/full", -32601),
        ("unknown/request", -32601),
    ] {
        c.frame(
            &json!({"jsonrpc":"2.0", "id":"session:🌎", "method":method,
                "params":{"textDocument":{"uri":uri},"position":{"line":-1,"character":0}}
            })
            .to_string(),
        );
        let response = c.recv();
        assert_eq!(response["id"], "session:🌎");
        assert_eq!(response["error"]["code"], code);
        assert!(response.get("result").is_none());
    }
    assert_eq!(c.at(uri, "hover", 1, 0)["contents"]["value"], "x : Int32");
    c.finish();
}

#[test]
fn only_running_sessions_accept_edits_and_queries() {
    let mut c = Client::start();
    let uri = "untitled:main";
    let query = json!({"jsonrpc":"2.0","id":"q","method":"textDocument/documentSymbol",
        "params":{"textDocument":{"uri":uri}}})
    .to_string();
    c.open(uri, USER);
    c.frame(&query);
    assert_eq!(c.recv()["error"]["code"], -32002);
    c.call(
        "initialize",
        json!({"initializationOptions":{"stdlibPath":false}}),
    );
    c.notify("initialized", json!({}));
    c.frame(&query);
    assert_eq!(c.recv()["error"]["code"], -32602);
    c.open(uri, USER);
    c.frame(r#"{"jsonrpc":"2.0","id":99,"method":"initialize","params":{}}"#);
    assert_eq!(c.recv()["error"]["code"], -32600);
    c.frame(&query);
    assert_eq!(c.recv()["result"][0]["name"], "User");
    c.call("shutdown", Value::Null);
    c.frame(&query);
    assert_eq!(c.recv()["error"]["code"], -32600);
    c.notify("exit", Value::Null);
    assert!(c.child.wait().unwrap().success());
}

const STRING: &str = "class String\n  def sparkle : String\n    self\n  end\nend\n";
const STRING_CALL: &str = "\"hi\".sparkle\n";

#[test]
fn native_sdk_cache_survives_restarts_and_rechecks_sources() {
    let project = Project::new();
    let sdk = Project::new();
    let cache = Project::new();
    let path = cache.0.join("microlite/stdlib.bin");
    let source = sdk.write("string.cr", STRING);
    project.write("main.cr", STRING_CALL);
    let inspect = || {
        project.inspect_with(
            "main.cr:1:8",
            Command::new(MICROLITE)
                .env("MICROLITE_STDLIB_PATH", &sdk.0)
                .env("XDG_CACHE_HOME", &cache.0),
        )
    };
    let fresh = inspect();
    assert_eq!(fresh["definition"][0]["uri"], source);
    let initial = fs::read(&path).unwrap();
    assert!(!initial.is_empty());
    assert_eq!(inspect(), fresh);
    fs::write(&path, &initial[..initial.len() / 2]).unwrap();
    assert_eq!(inspect(), fresh);
    assert_eq!(fs::read(&path).unwrap(), initial);
    sdk.write("string.cr", STRING.replace("sparkle", "shimmer"));
    assert_eq!(inspect()["definition"], json!([]));
    assert_ne!(fs::read(&path).unwrap(), initial);
}

#[test]
fn native_and_inspect_resolve_the_selected_standard_library_without_a_require() {
    let project = Project::new();
    let sdk = Project::new();
    let source = sdk.write("string.cr", STRING);
    sdk.write("unlisted.cr", STRING.replace("sparkle", "ghost"));
    let main = project.write("main.cr", STRING_CALL);
    let result = project.inspect_with(
        "main.cr:1:8",
        Command::new(MICROLITE).env("MICROLITE_STDLIB_PATH", &sdk.0),
    );
    assert_eq!(
        result["definition"],
        json!([{
            "uri":source,"range":{"start":{"line":1,"character":6},"end":{"line":1,"character":13}}
        }])
    );
    assert_eq!(result["hover"]["contents"]["value"], "def sparkle : String");

    let mut client = Client::init(json!({"initializationOptions":{"stdlibPath":sdk.0}}));
    client.open(&main, STRING_CALL);
    for method in ["definition", "hover"] {
        assert_eq!(client.at(&main, method, 0, 7), result[method]);
    }
    let completions = client.at(&main, "completion", 0, 5);
    assert_eq!(completions.as_array().unwrap().len(), 1);
    assert_eq!(completions[0]["label"], "sparkle");

    client.open(&source, &STRING.replace("sparkle", "glow"));
    assert_eq!(client.at(&main, "definition", 0, 7), json!([]));
    assert_eq!(client.at(&main, "completion", 0, 5)[0]["label"], "glow");
    client.close(&source);
    assert_eq!(client.at(&main, "definition", 0, 7), result["definition"]);
    client.finish();
}

#[test]
fn nested_sdk_sources_are_importable_from_the_project_and_the_prelude() {
    let project = Project::new();
    let sdk = Project::new();
    let platform = sdk.write("lib_c/fake/c/system.cr", USER.replace("User", "Platform"));
    let bridge = sdk.write("compiler/bridge.cr", "require \"./detail/tool\"\n");
    let tool = sdk.write("compiler/detail/tool.cr", USER);
    sdk.write("compiler/bridge.cr.bak", USER);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&sdk.0, sdk.0.join("compiler/loop")).unwrap();

    let source =
        "require \"compiler/bridge\"\ndef show(x : User, y : Platform)\n  x.name\n  y.name\nend\n";
    let main = project.write("main.cr", source);
    // No priority files yet. The explicit SDK URI must suffice to find imports.
    let inspected = project.inspect_with(
        "main.cr:3:6",
        Command::new(MICROLITE).env("MICROLITE_STDLIB_PATH", &sdk.0),
    );
    assert_eq!(inspected["definition"][0]["uri"], tool);

    sdk.write("prelude.cr", "require \"./lib_c/fake/c/system\"\n");
    sdk.write("string.cr", STRING);
    let mut client = Client::init(json!({
        "rootUri":project.uri(""), "initializationOptions":{"stdlibPath":sdk.0}
    }));
    client.open(&main, source);
    assert_eq!(client.at(&main, "definition", 0, 20)[0]["uri"], bridge);
    assert_eq!(
        client.at(&main, "definition", 2, 5),
        inspected["definition"]
    );
    assert_eq!(client.at(&main, "definition", 3, 5)[0]["uri"], platform);
    let choices = client.at(&main, "completion", 0, 18);
    let labels: Vec<_> = choices
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["compiler/bridge", "compiler/detail/tool"]);
    client.finish();
}

#[test]
fn stdio_prefers_absolute_crystal_path_entries_and_respects_overrides_and_opt_out() {
    let sdk = Project::new();
    let automatic = sdk.write("automatic/string.cr", STRING);
    let configured = sdk.write("configured/string.cr", STRING);
    sdk.write("lib/string.cr", STRING);
    let paths = std::env::join_paths([
        PathBuf::from("./lib"),
        sdk.0.join("absent"),
        sdk.0.join("automatic"),
    ])
    .unwrap();
    for (options, expected) in [
        (json!({}), json!(automatic)),
        (json!({"stdlibPath":""}), json!(automatic)),
        (
            json!({"stdlibPath":sdk.0.join("configured")}),
            json!(configured),
        ),
        (json!({"stdlibPath":false}), Value::Null),
        (json!({"stdlibPath":"./lib"}), Value::Null),
        (json!({"stdlibPath":sdk.0.join("absent")}), Value::Null),
    ] {
        let mut client = Client::start_with(
            Command::new(MICROLITE)
                .current_dir(&sdk.0)
                .env_remove("MICROLITE_STDLIB_PATH")
                .env("CRYSTAL_PATH", &paths),
        );
        client.call("initialize", json!({"initializationOptions":options}));
        client.notify("initialized", json!({}));
        client.open("untitled:main", STRING_CALL);
        let defs = client.at("untitled:main", "definition", 0, 7);
        assert_eq!(defs[0]["uri"], expected, "{options}");
        if expected.is_null() {
            assert_eq!(defs, json!([]));
            assert_eq!(client.at("untitled:main", "completion", 0, 5), json!([]));
        }
        client.finish();
    }
}

#[test]
fn inspect_finds_an_installation_under_a_custom_homebrew_prefix() {
    let project = Project::new();
    let sdk = Project::new();
    let source = sdk.write("share/crystal/src/string.cr", STRING);
    project.write("main.cr", STRING_CALL);
    let result = project.inspect_with(
        "main.cr:1:8",
        Command::new(MICROLITE)
            .env_remove("MICROLITE_STDLIB_PATH")
            .env_remove("CRYSTAL_PATH")
            .env("PATH", sdk.0.join("missing"))
            .env("HOMEBREW_PREFIX", &sdk.0),
    );
    assert_eq!(result["definition"][0]["uri"], source);
}

#[test]
fn project_entrypoint_connects_sibling_files_in_inspect_and_both_stdio_root_forms() {
    let project = Project::new();
    project.write(
        ".microlite.json",
        r#"{"entrypoints":[{"path":"boot/app.cr","flags":["custom"],"crystalVersion":"1.19.0"},{"path":"boot/other.cr"}],"unknown":true}"#,
    );
    project.write(
        "boot/app.cr",
        r#"{% if flag?(:custom) && compare_versions(Crystal::VERSION, "1.20.0") < 0 %}
  require "../models/user"
{% else %}
  require "../spec/user"
{% end %}
require "../views/card"
"#,
    );
    project.write(
        "boot/other.cr",
        "require \"../spec/user\"\nrequire \"../views/card\"\n",
    );
    let model = project.write("models/user.cr", USER);
    let other = project.write("spec/user.cr", USER);
    let caller = "def card(x : User)\n  x.name\nend\n";
    let main = project.write("views/card.cr", caller);
    let result = project.inspect("views/card.cr:2:6");
    assert_eq!(
        result["definition"].as_array().unwrap().len(),
        1,
        "{result}"
    );
    assert_eq!(result["definition"][0]["uri"], model);
    assert_eq!(result["hover"]["contents"]["value"], "def name : String");

    for params in [
        json!({"rootUri":project.uri("")}),
        json!({"workspaceFolders":[{"uri":project.uri(""),"name":"example"}]}),
    ] {
        let mut client = Client::init(params);
        client.open(&main, caller);
        assert_eq!(client.at(&main, "definition", 1, 5), result["definition"]);
        assert_eq!(client.at(&main, "completion", 1, 4)[0]["label"], "name");
        client.finish();
    }

    for options in [
        json!({"activeEntrypoint":"boot/other.cr", "stdlibPath":false}),
        json!({"entrypoints":[{"path":"boot/app.cr","flags":[]}], "stdlibPath":false}),
    ] {
        let mut client =
            Client::init(json!({"rootUri":project.uri(""), "initializationOptions":options}));
        client.open(&main, caller);
        let targets = client.at(&main, "definition", 1, 5);
        assert_eq!(targets.as_array().unwrap().len(), 1);
        assert_eq!(targets[0]["uri"], other);
        client.finish();
    }

    fs::remove_file(project.0.join(".microlite.json")).unwrap();
    assert_eq!(
        project.inspect("views/card.cr:2:6")["definition"],
        json!([])
    );
}

#[test]
fn project_stdlib_paths_are_folder_relative_and_initialization_options_take_priority() {
    let project = Project::new();
    let override_sdk = Project::new();
    project.write(
        ".microlite.json",
        r#"{"stdlibPath":"toolchain/src","unknown":"invalid"}"#,
    );
    let local = project.write("toolchain/src/string.cr", STRING);
    let external = override_sdk.write("string.cr", STRING);
    let main = project.write("app/main.cr", STRING_CALL);
    let inspected = project.inspect("app/main.cr:1:8");
    assert_eq!(inspected["definition"][0]["uri"], local);
    for (options, expected) in [
        (json!({}), json!(local)),
        (json!({"stdlibPath":override_sdk.0}), json!(external)),
        (json!({"stdlibPath":false}), Value::Null),
    ] {
        let mut client =
            Client::init(json!({"rootUri":project.uri(""),"initializationOptions":options}));
        client.open(&main, STRING_CALL);
        assert_eq!(client.at(&main, "definition", 0, 7)[0]["uri"], expected);
        client.finish();
    }
}

#[cfg(unix)]
#[test]
fn crystal_env_discovers_the_active_sdk_for_inspect_and_stdio_without_running_project_code() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new();
    let tools = Project::new();
    let sdk = Project::new();
    let source = sdk.write("crystal sdk/src/string.cr", STRING);
    let main = project.write("main.cr", STRING_CALL);
    project.write("shard.yml", "name: demo");
    project.write("bin/crystal", "#!/bin/sh\ntouch \"$PROJECT_MARKER\"\n");
    tools.write(
        "bin/crystal",
        r#"#!/bin/sh
[ "$#" = 2 ] && [ "$1" = env ] && [ "$2" = CRYSTAL_PATH ] || exit 1
[ "$PWD" != "$PROJECT" ] || exit 2
printf 'lib:%s/absent:%s/crystal sdk/src\n' "$SDK" "$SDK"
"#,
    );
    for dir in [&project, &tools] {
        fs::set_permissions(dir.0.join("bin/crystal"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let marker = project.0.join("ran");
    let command = || {
        let mut cmd = Command::new(MICROLITE);
        cmd.current_dir(&project.0)
            .env_remove("CRYSTAL_PATH")
            .env_remove("MICROLITE_STDLIB_PATH")
            .env("SDK", &sdk.0)
            .env("PROJECT", &project.0)
            .env("PROJECT_MARKER", &marker)
            .env("PATH", env_paths(&project, &tools));
        cmd
    };
    fn env_paths(project: &Project, tools: &Project) -> std::ffi::OsString {
        std::env::join_paths([
            PathBuf::from("bin"),
            project.0.join("bin"),
            tools.0.join("bin"),
            PathBuf::from("/usr/bin"),
        ])
        .unwrap()
    }
    let result = project.inspect_with("main.cr:1:8", &mut command());
    assert_eq!(result["definition"][0]["uri"], source);
    let mut client = Client::start_with(&mut command());
    client.call("initialize", json!({"rootUri":project.uri("")}));
    client.notify("initialized", json!({}));
    client.open(&main, STRING_CALL);
    assert_eq!(client.at(&main, "definition", 0, 7), result["definition"]);
    client.finish();
    assert!(!marker.exists());
    // A failing compiler leaves the installation fallback available.
    let backup = tools.write("share/crystal/src/string.cr", STRING);
    tools.write("bin/crystal", "#!/bin/sh\nexit 42\n");
    let fallback = project.inspect_with("main.cr:1:8", command().env("HOMEBREW_PREFIX", &tools.0));
    assert_eq!(fallback["definition"][0]["uri"], backup);
}

#[test]
fn stdio_index_progress_needs_both_client_support_and_creation_approval() {
    let project = Project::new();
    let sdk = Project::new();
    let user = project.write("user.cr", USER);
    sdk.write("string.cr", STRING);
    sdk.write("extra/other.cr", "class Other; end");
    let main = project.uri("main.cr");
    let mut c = Client::start();
    c.call(
        "initialize",
        json!({
            "rootUri":project.uri(""),
            "capabilities":{"window":{"workDoneProgress":true}},
            "initializationOptions":{"stdlibPath":sdk.0}
        }),
    );
    // No server request may precede initialized.
    c.notify("initialized", json!({}));
    let create = c.recv();
    assert_eq!(create["method"], "window/workDoneProgress/create");
    let token = &create["params"]["token"];
    assert!(token.is_string());
    // Indexing and ordinary requests continue before the client replies.
    c.open(&main, SOURCE);
    assert_eq!(c.at(&main, "definition", 2, 5)[0]["uri"], user);
    let ack = json!({"jsonrpc":"2.0","id":create["id"],"result":null}).to_string();
    c.frame(&ack);
    let begin = c.recv();
    assert_eq!(begin["method"], "$/progress");
    assert_eq!(&begin["params"]["token"], token);
    assert_eq!(begin["params"]["value"]["kind"], "begin");
    assert_eq!(begin["params"]["value"]["title"], "Microlite · Indexing…");
    assert_eq!(begin["params"]["value"]["cancellable"], false);
    assert!(begin["params"]["value"].get("percentage").is_none());
    let end = c.recv();
    assert_eq!(end["method"], "$/progress");
    assert_eq!(&end["params"]["token"], token);
    assert_eq!(
        end["params"]["value"],
        json!({"kind":"end","message":"3 files"})
    );
    c.frame(&ack);
    c.notify("initialized", json!({}));
    c.finish();
}

#[test]
fn unsupported_refused_or_unanswered_progress_never_interrupts_the_session() {
    let project = Project::new();
    let user = project.write("user.cr", USER);
    for mode in ["unsupported", "rejected", "pending"] {
        let mut c = Client::init(json!({
            "rootUri":project.uri(""),
            "capabilities":{"window":{"workDoneProgress":mode != "unsupported"}}
        }));
        let mut late = None;
        if mode != "unsupported" {
            let create = c.recv();
            assert_eq!(create["method"], "window/workDoneProgress/create");
            if mode == "rejected" {
                c.frame(
                    &json!({"jsonrpc":"2.0","id":create["id"],"error":{
                        "code":-32601,"message":"not available"
                    }})
                    .to_string(),
                );
            } else {
                late = Some(json!({"jsonrpc":"2.0","id":create["id"],"result":null}));
            }
        }
        let main = project.uri("main.cr");
        c.open(&main, SOURCE);
        assert_eq!(c.at(&main, "definition", 2, 5)[0]["uri"], user);
        c.call("shutdown", Value::Null);
        if let Some(reply) = late {
            c.frame(&reply.to_string());
        }
        c.notify("exit", Value::Null);
        assert!(c.child.wait().unwrap().success());
        assert!(c.replies.recv_timeout(Duration::from_secs(1)).is_err());
    }
}

#[cfg(windows)]
#[test]
fn encoded_windows_drives_share_the_native_disk_and_open_document_index() {
    fn editor(uri: &str) -> String {
        let (drive, tail) = uri
            .strip_prefix("file:///")
            .unwrap()
            .split_once(":/")
            .unwrap();
        format!("file:///{}%3A/{tail}", drive.to_ascii_lowercase())
    }

    let project = Project::new();
    let main = editor(&project.write("main.cr", SOURCE));
    let user = project.write("user.cr", USER);
    let mut c = Client::init(json!({"rootUri":editor(&project.uri(""))}));
    c.open(&main, SOURCE);
    assert_eq!(c.at(&main, "definition", 2, 5)[0]["uri"], user);
    c.open(&editor(&user), &USER.replace("name", "draft"));
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "draft");
    c.close(&editor(&user));
    project.write("user.cr", USER.replace("name", "saved"));
    c.watched(&editor(&user), 2);
    assert_eq!(c.at(&main, "completion", 2, 4)[0]["label"], "saved");
    c.finish();
}

#[test]
fn references_and_rename_follow_versioned_overlays_and_closed_template_edits() {
    let project = Project::new();
    let caller = SOURCE.replace("  x.name", "  x.name\r\n  ECR.render(\"profile.ecr\")");
    let main = project.write("main.cr", &caller);
    let user = project.write("user.cr", USER);
    let view = project.write("profile.ecr", "💎 <%= x.name %>");
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    c.open(&main, &caller);
    c.change(&main, 3, &format!("# draft\r\n{caller}"));
    c.change(&main, 2, &caller);
    let at = json!({"textDocument":{"uri":main}, "position":{"line":3,"character":5}});
    let mut refs = at.clone();
    refs["context"] = json!({"includeDeclaration":false});
    let sites = c.call("textDocument/references", refs.clone());
    let range = |line: u32, start: u32| {
        json!({
            "start":{"line":line,"character":start}, "end":{"line":line,"character":start+4}
        })
    };
    assert_eq!(
        sites,
        json!([
            {"uri":main,"range":range(3,4)},
            {"uri":view,"range":range(0,9)}
        ])
    );
    assert_eq!(
        c.call("textDocument/prepareRename", at.clone()),
        json!({"range":range(3,4),"placeholder":"name"})
    );
    let mut rename = at;
    rename["newName"] = json!("display_name");
    let result = c.call("textDocument/rename", rename.clone());
    let edit = |uri: &str, version: Option<u32>, span: Value| {
        json!({
            "textDocument":{"uri":uri,"version":version},
            "edits":[{"range":span,"newText":"display_name"}]
        })
    };
    assert_eq!(
        result["documentChanges"],
        json!([
            edit(&main, Some(3), range(3, 4)),
            edit(&view, None, range(0, 9)),
            edit(&user, None, range(1, 6))
        ])
    );
    // A plan must never write to disk or retain stale uses after a watcher event.
    assert_eq!(fs::read_to_string(project.0.join("user.cr")).unwrap(), USER);
    project.write("profile.ecr", "<p>x.name</p>");
    c.watched(&view, 2);
    refs["context"]["includeDeclaration"] = json!(true);
    assert_eq!(
        c.call("textDocument/references", refs),
        json!([
            {"uri":main,"range":range(3,4)}, {"uri":user,"range":range(1,6)}
        ])
    );
    assert_eq!(
        c.call("textDocument/rename", rename)["documentChanges"],
        json!([
            edit(&main, Some(3), range(3, 4)),
            edit(&user, None, range(1, 6))
        ])
    );
    c.finish();
}

#[test]
fn unreadable_sources_prevent_partial_rename_plans_on_startup_and_after_prepare() {
    for at_start in [true, false] {
        let project = Project::new();
        let main = project.write("main.cr", SOURCE);
        project.write("user.cr", USER);
        let bad = project.write("unreadable.ecr", "");
        if at_start {
            project.write("unreadable.ecr", [0xff]);
        }
        let mut c = Client::init(json!({"rootUri":project.uri("")}));
        c.open(&main, SOURCE);
        if !at_start {
            assert_eq!(c.at(&main, "prepareRename", 2, 5)["placeholder"], "name");
            project.write("unreadable.ecr", [0xff]);
            c.watched(&bad, 2);
        }
        for method in ["textDocument/prepareRename", "textDocument/rename"] {
            c.frame(&json!({"jsonrpc":"2.0","id":"unsafe","method":method,"params":{
                "textDocument":{"uri":main},"position":{"line":2,"character":5},"newName":"label"
            }}).to_string());
            let error = c.recv();
            assert_eq!(error["id"], "unsafe");
            assert!(error.get("result").is_none(), "{error}");
            assert_eq!(error["error"]["code"], -32803);
            assert!(
                error["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("index")
            );
        }
        assert_eq!(
            c.at(&main, "hover", 2, 5)["contents"]["value"],
            "def name : String"
        );
        c.finish();
    }
}

#[cfg(unix)]
mod macro_compiler {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const TEXT: &str = "class Item\n  generate :title\nend\nItem.new.title\nItem.new.price\n";

    fn compiler(tools: &Project, project: &Project) -> Command {
        tools.write(
            "bin/crystal",
            r#"#!/bin/sh
[ "$1" = build ] || exit 42
printf '%s\n' "$@" > .args
printf '%s' "$CRYSTAL_PATH" > .sdk
cat > .input
if [ -f .wait ]; then
  echo started > .running
  exec /bin/sleep 30
fi
for entry do :; done
marker=$(sed -n 's/.*marker = "\(MICROLITE_[^"]*\)".*/\1/p' .input)
echo other-output
printf '%s["%s",2,3,"Item","def %s : String; end"]\n' "$marker" "$entry" "$(cat .method)"
exit 1
"#,
        );
        fs::set_permissions(
            tools.0.join("bin/crystal"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        // A project-local compiler must never be chosen, even with --macros.
        project.write("bin/crystal", "#!/bin/sh\ntouch .wrong_compiler\n");
        fs::set_permissions(
            project.0.join("bin/crystal"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let mut command = Command::new(MICROLITE);
        command
            .env(
                "PATH",
                std::env::join_paths([
                    project.0.join("bin"),
                    tools.0.join("bin"),
                    PathBuf::from("/usr/bin"),
                    PathBuf::from("/bin"),
                ])
                .unwrap(),
            )
            .env("CRYSTAL_PATH", "extra");
        command
    }

    fn wait_for(mut condition: impl FnMut() -> bool) {
        let start = std::time::Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for native compiler"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn saved(client: &mut Client, uri: &str) {
        client.notify("textDocument/didSave", json!({"textDocument":{"uri":uri}}));
    }

    // A fake compiler records its arguments and emits a controlled helper.
    // No project code or system Crystal installation is used in this suite.
    fn generator_client(project: &Project, tools: &Project, enabled: bool) -> Client {
        let mut cmd = compiler(tools, project);
        tools.write(
            "bin/crystal",
            r#"#!/bin/sh
[ "$1" = build ] || exit 42
for arg do
  case "$arg" in
    --no-codegen) cat >/dev/null; exit 0 ;;
    -o) output=1; continue ;;
  esac
  if [ "$output" = 1 ]; then exe=$arg; break; fi
done
[ -n "$exe" ] || exit 45
printf '%s\n' "$*" >>.compiles
printf '%s' "$exe" >.executable
cat >"$exe" <<'SCRIPT'
#!/bin/sh
printf '%s\n' "$1" >>.calls
[ "$#" = 3 ] && [ "$2" = 'λ ; touch bad' ] && [ "$3" = '' ] || exit 13
case "$1" in
  first) printf 'def self.%s; end\n' "$(cat method.txt)" ;;
  other) printf 'def self.other; end\n' ;;
  fail) printf 'def self.invalid; end'; exit 1 ;;
  slow)
    printf 'def self.stale; end'
    ( /bin/sleep 1; touch .escaped ) &
    touch .waiting
    wait
    ;;
esac
SCRIPT
chmod 700 "$exe"
"#,
        );
        if enabled {
            cmd.arg("--macros");
        }
        let mut c = Client::start_with(&mut cmd);
        c.call("initialize",json!({"rootUri":project.uri(""),"initializationOptions":{"stdlibPath":false,"macros":true}}));
        c.notify("initialized", json!({}));
        c
    }

    const GENERATOR: &str = r#"class Generated
  {{ run("./generate", "first", "λ ; touch bad", "") }}
  {{ run("./generate", "other", "λ ; touch bad", "") }}
  {{ run("./generate", "fail", "λ ; touch bad", "") }}
end
Generated.original
Generated.other
Generated.invalid
Generated.changed
"#;

    #[test]
    fn native_generators_are_opt_in_preserve_argv_cache_binaries_and_retract_stale_results() {
        let project = Project::new();
        let tools = Project::new();
        let app = project.write("main.cr", GENERATOR);
        project.write(
            ".microlite.json",
            r#"{"entrypoints":[{"path":"main.cr","flags":["unix","feature"]}]}"#,
        );
        let generator = project.write("generate.cr", "# fake");
        let data = project.write("method.txt", "original");
        let mut plain = generator_client(&project, &tools, false);
        plain.open(&app, GENERATOR);
        assert_eq!(plain.at(&app, "definition", 5, 13), json!([]));
        plain.finish();
        assert!(!project.0.join(".compiles").exists());

        let mut c = generator_client(&project, &tools, true);
        c.open(&app, GENERATOR);
        let logs = |file: &str| fs::read_to_string(project.0.join(file)).unwrap_or_default();
        wait_for(|| c.at(&app, "definition", 5, 13)[0]["uri"] == app);
        wait_for(|| c.at(&app, "definition", 6, 13)[0]["uri"] == app);
        wait_for(|| logs(".calls").contains("fail"));
        assert_eq!(c.at(&app, "definition", 7, 13), json!([]));
        assert_eq!(logs(".compiles").lines().count(), 1);
        assert!(logs(".compiles").contains("-D feature"));
        assert!(!logs(".compiles").contains("unix"));
        assert_eq!(logs(".calls").lines().count(), 3);
        assert!(!project.0.join("bad").exists());
        assert!(!project.0.join(".wrong_compiler").exists());

        c.change(&app, 2, &format!("{GENERATOR}# unsaved"));
        assert_eq!(c.at(&app, "definition", 5, 13), json!([]));
        assert_eq!(logs(".calls").lines().count(), 3);
        c.change(&app, 3, GENERATOR);
        project.write("method.txt", "changed");
        c.watched(&data, 2);
        wait_for(|| c.at(&app, "definition", 8, 13)[0]["uri"] == app);
        assert_eq!(c.at(&app, "definition", 5, 13), json!([]));
        assert_eq!(logs(".compiles").lines().count(), 1);
        project.write("generate.cr", "# modified");
        c.watched(&generator, 2);
        wait_for(|| c.at(&app, "definition", 8, 13)[0]["uri"] == app);
        assert_eq!(logs(".compiles").lines().count(), 2);
        c.finish();
        assert!(!PathBuf::from(logs(".executable")).exists());
    }

    #[test]
    fn native_stuck_generator_does_not_block_queries_or_survive_save_or_shutdown() {
        let tools = Project::new();
        let mut projects = vec![];
        for save in [false, true] {
            let project = Project::new();
            let text = GENERATOR
                .replace("\"first\"", "\"slow\"")
                .replace("Generated.original", "Generated.stale");
            let app = project.write("main.cr", &text);
            project.write("generate.cr", "# helper");
            project.write("method.txt", "original");
            let mut c = generator_client(&project, &tools, true);
            c.open(&app, &text);
            wait_for(|| {
                c.at(&app, "definition", 5, 13);
                project.0.join(".waiting").exists()
            });
            assert_eq!(c.at(&app, "definition", 5, 13), json!([]));
            let started = std::time::Instant::now();
            if save {
                project.write("main.cr", GENERATOR);
                c.change(&app, 2, GENERATOR);
                saved(&mut c, &app);
                wait_for(|| c.at(&app, "definition", 5, 13)[0]["uri"] == app);
            }
            c.finish();
            assert!(started.elapsed() < Duration::from_secs(3));
            projects.push(project);
        }
        std::thread::sleep(Duration::from_millis(1100));
        for project in projects {
            assert!(!project.0.join(".escaped").exists());
        }
    }

    #[test]
    fn native_generator_target_switch_respects_version_pins_and_declines_unsaved_data() {
        let tools = Project::new();
        let project = Project::new();
        let app = project.write("main.cr", GENERATOR);
        project.write("generate.cr", "# helper");
        let data = project.write("method.txt", "original");
        project.write(
            ".microlite.json",
            json!({"entrypoints":[
                {"name":"pinned","path":"main.cr","crystalVersion":"1.13.0"},
                {"name":"local","path":"main.cr"}
            ]})
            .to_string(),
        );
        let mut c = generator_client(&project, &tools, true);
        c.open(&app, GENERATOR);
        assert_eq!(c.at(&app, "definition", 5, 13), json!([]));
        c.notify("textDocument/didOpen",json!({"textDocument":{"uri":data,"version":1,"languageId":"plaintext","text":"draft"}}));
        c.call(
            "microlite/selectEntrypoint",
            json!({"rootUri":project.uri(""),"name":"local"}),
        );
        assert_eq!(c.at(&app, "definition", 5, 13), json!([]));
        assert!(!project.0.join(".compiles").exists());
        c.close(&data);
        wait_for(|| c.at(&app, "definition", 5, 13)[0]["uri"] == app);
        c.call(
            "microlite/selectEntrypoint",
            json!({"rootUri":project.uri(""),"name":"pinned"}),
        );
        assert_eq!(c.at(&app, "definition", 5, 13), json!([]));
        c.finish();
    }

    #[test]
    fn native_macros_are_opt_in_and_follow_the_selected_entry_flags_and_sdk() {
        let project = Project::new();
        let tools = Project::new();
        let app = project.write("custom/app.cr", TEXT);
        project.write("main.cr", "wrong entry");
        project.write("sdk/prelude.cr", "");
        project.write(".microlite.json",json!({"entrypoints":[{"path":"other.cr"},{"name":"custom","path":"custom\\app.cr","flags":["unix","darwin","feature","linux","x86_64"]}],"activeEntrypoint":"custom","stdlibPath":"sdk","macros":true}).to_string());
        project.write(".method", "title");
        let params = json!({"rootUri":project.uri(""),"initializationOptions":{"macros":true}});
        let mut cmd = compiler(&tools, &project);
        let mut plain = Client::start_with(&mut cmd);
        assert_eq!(
            plain.call("initialize", params.clone())["capabilities"]["textDocumentSync"],
            1
        );
        plain.notify("initialized", json!({}));
        plain.open(&app, TEXT);
        saved(&mut plain, &app);
        assert_eq!(plain.at(&app, "definition", 3, 10), json!([]));
        plain.finish();
        assert!(!project.0.join(".args").exists());

        let mut c = Client::start_with(compiler(&tools, &project).arg("--macros"));
        assert_eq!(
            c.call("initialize", params)["capabilities"]["textDocumentSync"],
            json!({"openClose":true,"change":1,"save":true})
        );
        c.notify("initialized", json!({}));
        c.open(&app, TEXT);
        wait_for(|| c.at(&app, "definition", 3, 10)[0]["uri"] == app);
        let got = c.at(&app, "definition", 3, 10);
        assert_eq!(got[0]["range"]["start"], json!({"line":1,"character":2}));
        assert_eq!(
            fs::read_to_string(project.0.join(".args")).unwrap(),
            format!(
                "build\n--no-codegen\n--no-debug\n--no-color\n--format\njson\n-D\nfeature\n--stdin-filename\n{}/custom/app.cr\n",
                project.0.display()
            )
        );
        let input = fs::read_to_string(project.0.join(".input")).unwrap();
        assert!(
            input.starts_with(TEXT)
                && input.contains("macro finished")
                && !input.contains("MICROLITE_PROJECT_ROOT")
        );
        assert_eq!(
            fs::read_to_string(project.0.join(".sdk")).unwrap(),
            format!("lib:{}/sdk:extra", project.0.display())
        );
        assert!(!project.0.join(".wrong_compiler").exists());
        project.write(".method", "price");
        saved(&mut c, &app);
        wait_for(|| c.at(&app, "definition", 4, 10)[0]["uri"] == app);
        assert_eq!(c.at(&app, "definition", 3, 10), json!([]));
        c.finish();
    }

    #[test]
    fn a_stuck_compiler_allows_queries_and_is_cancelled_by_save_and_eof() {
        let project = Project::new();
        let tools = Project::new();
        let app = project.write("other.cr", TEXT);
        project.write(".method", "title");
        project.write(".wait", "");
        let mut c = Client::start_with(compiler(&tools, &project).arg("--macros"));
        c.call(
            "initialize",
            json!({"rootUri":project.uri(""),"initializationOptions":{"stdlibPath":false}}),
        );
        c.notify("initialized", json!({}));
        c.open(&app, TEXT);
        saved(&mut c, &app);
        wait_for(|| project.0.join(".running").exists());
        assert_eq!(c.at(&app, "definition", 3, 10), json!([]));
        fs::remove_file(project.0.join(".wait")).unwrap();
        saved(&mut c, &app);
        wait_for(|| c.at(&app, "definition", 3, 10)[0]["uri"] == app);

        project.write(".wait", "");
        fs::remove_file(project.0.join(".running")).unwrap();
        saved(&mut c, &app);
        wait_for(|| project.0.join(".running").exists());
        c.child.stdin.take();
        wait_for(|| c.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn nested_projects_run_their_own_compiler_jobs_and_skip_symlinked_entries() {
        let project = Project::new();
        let tools = Project::new();
        let outer = project.write("main.cr", TEXT);
        let nested = project.write("child #{untrusted}/src/main.cr", TEXT);
        project.write(".method", "title");
        project.write("child #{untrusted}/.method", "price");
        project.write("linked/.method", "title");
        std::os::unix::fs::symlink(project.0.join("main.cr"), project.0.join("linked/main.cr"))
            .unwrap();
        let mut c = Client::start_with(compiler(&tools, &project).arg("--macros"));
        c.call(
            "initialize",
            json!({
                "workspaceFolders": [
                    {"uri":project.uri("")},
                    {"uri":project.uri("child #{untrusted}")},
                    {"uri":project.uri("linked")}
                ],
                "initializationOptions":{"stdlibPath":false}
            }),
        );
        c.notify("initialized", json!({}));
        c.open(&outer, TEXT);
        c.open(&nested, TEXT);
        wait_for(|| c.at(&outer, "definition", 3, 10)[0]["uri"] == outer);
        wait_for(|| c.at(&nested, "definition", 4, 10)[0]["uri"] == nested);
        assert_eq!(c.at(&outer, "definition", 4, 10), json!([]));
        assert_eq!(c.at(&nested, "definition", 3, 10), json!([]));
        assert!(
            fs::read_to_string(project.0.join("child #{untrusted}/.input"))
                .unwrap()
                .contains(r"child \#{untrusted}/")
        );
        assert!(!project.0.join("linked/.args").exists());
        project.write(".method", "price");
        project.write("child #{untrusted}/.method", "title");
        saved(&mut c, &nested);
        wait_for(|| c.at(&nested, "definition", 3, 10)[0]["uri"] == nested);
        assert_eq!(c.at(&outer, "definition", 3, 10)[0]["uri"], outer);
        c.finish();
    }
}

#[test]
fn client_reference_progress_is_independent_of_server_index_progress() {
    let project = Project::new();
    project.write("user.cr", USER);
    let main = project.uri("main.cr");
    for indexing in [false, true] {
        let mut c = Client::start();
        let result = c.call(
            "initialize",
            json!({
                "rootUri":project.uri(""),
                "initializationOptions":{"stdlibPath":false},
                "capabilities":{"window":{"workDoneProgress":indexing}}
            }),
        );
        assert_eq!(
            result["capabilities"]["referencesProvider"],
            json!({"workDoneProgress":true})
        );
        c.notify("initialized", json!({}));
        if indexing {
            // Leave server-initiated progress pending throughout the search.
            assert_eq!(c.recv()["method"], "window/workDoneProgress/create");
        }
        c.open(&main, SOURCE);
        let params = json!({"textDocument":{"uri":main},"position":{"line":2,"character":5},
            "context":{"includeDeclaration":false}, "partialResultToken":"parts"});
        for (token, line) in [(json!("first"), 2), (json!(0), 2), (json!(-7), 99)] {
            let mut search = params.clone();
            search["workDoneToken"] = token.clone();
            search["position"]["line"] = json!(line);
            c.frame(
                &json!({"jsonrpc":"2.0","id":"refs","method":"textDocument/references",
                "params":search})
                .to_string(),
            );
            for value in [
                json!({"kind":"begin","title":"Microlite · Finding references…","cancellable":true}),
                json!({"kind":"end"}),
            ] {
                assert_eq!(
                    c.recv(),
                    json!({"jsonrpc":"2.0","method":"$/progress",
                    "params":{"token":token,"value":value}})
                );
            }
            let response = c.recv();
            assert_eq!(response["id"], "refs");
            if line == 99 {
                assert_eq!(response["error"]["code"], -32602);
            } else {
                assert_eq!(response["result"][0]["uri"], main);
            }
        }

        // A partial-result token, malformed token or notification never
        // authorizes a work-done stream.
        let mut notification = params.clone();
        notification["workDoneToken"] = json!("notice");
        c.notify("textDocument/references", notification);
        let expected = c.call("textDocument/references", params.clone());
        assert_eq!(expected[0]["uri"], main);
        for invalid in [Value::Null, json!(false), json!(0.5)] {
            let mut search = params.clone();
            search["workDoneToken"] = invalid;
            assert_eq!(c.call("textDocument/references", search), expected);
        }
        c.finish();
    }
}

#[test]
fn a_failed_sdk_read_cannot_certify_a_wildcard_require() {
    for partial in [false, true] {
        let project = Project::new();
        let sdk = Project::new();
        sdk.write("prelude.cr", "require \"./parts/*\"");
        sdk.write(
            "parts/string.cr",
            "class Object; end\nclass Reference; end\nclass String; end",
        );
        if partial {
            sdk.write("parts/extension.cr", [0xff]);
        }
        let main = project.uri("main.cr");
        let mut c = Client::init(
            json!({"rootUri":project.uri(""),"initializationOptions":{"stdlibPath":sdk.0}}),
        );
        c.open(&main, "\"tea\".szie");
        let items = c.at(&main, "diagnostic", 0, 7)["items"].clone();
        assert_eq!(
            items.as_array().unwrap().len(),
            usize::from(!partial),
            "{items}"
        );
        if !partial {
            assert_eq!(items[0]["code"], "undefined-method");
        }
        c.finish();
    }
}

const INPUT_MACRO: &str = r#"class Catalogue
  macro install
    {% if read_file?("names/method 💎.txt") %}
      def self.{{read_file("names/method 💎.txt").strip.id}}; end
    {% else %}
      def self.absent; end
    {% end %}
    {% if file_exists?("names") %}
      def self.folder; end
    {% end %}
  end
  install
end
Catalogue.absent
Catalogue.saved
Catalogue.draft
Catalogue.other
Catalogue.folder
"#;
const METHOD_FILE: &str = "names/method 💎.txt";

#[test]
fn native_macro_files_observe_create_overlay_late_save_discard_delete_and_denied_reads() {
    let project = Project::new();
    let main = project.write("main.cr", INPUT_MACRO);
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    c.open(&main, INPUT_MACRO);
    let has = |c: &mut Client, line| c.at(&main, "definition", line, 11)[0]["uri"] == main;
    assert!(has(&mut c, 13));
    assert!(!has(&mut c, 17));
    let file = project.write(METHOD_FILE, " saved\n");
    c.watched(&project.uri("names"), 1);
    c.watched(&file, 1);
    assert!(has(&mut c, 14));
    assert!(has(&mut c, 17));
    assert!(!has(&mut c, 13));
    assert_eq!(
        project.inspect("main.cr:15:12")["definition"][0]["uri"],
        main
    );
    c.notify(
        "textDocument/didOpen",
        json!({"textDocument":{"uri":file,"version":1,"languageId":"plaintext","text":"other"}}),
    );
    assert!(has(&mut c, 16));
    c.change(&file, 3, "draft");
    c.change(&file, 2, "saved");
    project.write(METHOD_FILE, "other");
    c.watched(&file, 2);
    assert!(has(&mut c, 15));
    assert!(!has(&mut c, 14));
    assert!(!has(&mut c, 16));
    c.close(&file);
    assert!(!has(&mut c, 15));
    assert!(has(&mut c, 16));
    for unreadable in [vec![0xff], vec![b's'; 4 * 1024 * 1024 + 1]] {
        project.write(METHOD_FILE, unreadable);
        c.watched(&file, 2);
        assert!(!has(&mut c, 16));
        assert!(!has(&mut c, 13));
    }
    fs::remove_file(project.0.join(METHOD_FILE)).unwrap();
    c.watched(&file, 3);
    assert!(has(&mut c, 13));
    c.finish();
}

#[test]
fn native_macro_inputs_poll_only_requested_paths_even_without_client_events() {
    let project = Project::new();
    let main = project.write("main.cr", INPUT_MACRO);
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    let file = project.uri(METHOD_FILE);
    c.notify(
        "textDocument/didOpen",
        json!({"textDocument":{"uri":file,"version":1,"languageId":"plaintext","text":"draft"}}),
    );
    c.open(&main, INPUT_MACRO);
    assert_eq!(c.at(&main, "definition", 15, 11)[0]["uri"], main);
    c.close(&file);
    assert_eq!(c.at(&main, "definition", 13, 11)[0]["uri"], main);
    project.write(METHOD_FILE, "other");
    let start = std::time::Instant::now();
    while c.at(&main, "definition", 16, 11)[0]["uri"] != main {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(c.at(&main, "definition", 13, 11), json!([]));
    c.finish();
}

#[cfg(unix)]
#[test]
fn native_macro_inputs_check_symlink_targets_on_every_refresh() {
    let project = Project::new();
    let outside = Project::new();
    let main = project.write("main.cr", INPUT_MACRO);
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    let file = project.write(METHOD_FILE, "saved");
    c.open(&main, INPUT_MACRO);
    assert_eq!(c.at(&main, "definition", 14, 11)[0]["uri"], main);
    fs::remove_dir_all(project.0.join("names")).unwrap();
    std::os::unix::fs::symlink(&outside.0, project.0.join("names")).unwrap();
    c.watched(&file, 3);
    assert_eq!(c.at(&main, "definition", 13, 11), json!([]));
    assert_eq!(c.at(&main, "definition", 14, 11), json!([]));
    outside.write("method 💎.txt", "draft");
    c.watched(&file, 1);
    assert_eq!(c.at(&main, "definition", 15, 11), json!([]));
    c.finish();
}

#[cfg(unix)]
#[test]
fn watched_crystal_symlinks_cannot_smuggle_external_macro_inputs_into_the_source_index() {
    let project = Project::new();
    let outside = Project::new();
    let text = INPUT_MACRO.replace(METHOD_FILE, "linked/name.cr");
    let main = project.write("main.cr", &text);
    let external = outside.write("name.cr", "draft\n");
    std::os::unix::fs::symlink(&outside.0, project.0.join("linked")).unwrap();
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    c.open(&main, &text);
    c.watched(&project.uri("linked/name.cr"), 1);
    assert_eq!(c.at(&main, "definition", 15, 11), json!([]));
    assert_eq!(c.at(&main, "definition", 13, 11), json!([]));
    // A user can still explicitly open another document outside the folder.
    c.open(&external, USER);
    assert_eq!(
        c.at(&external, "hover", 1, 7)["contents"]["value"],
        "def name : String"
    );
    c.finish();
}

#[test]
fn registered_watchers_track_shard_install_upgrade_and_removal() {
    let project = Project::new();
    let main = project.write("main.cr", SOURCE.replace("./user", "user"));
    let mut c = Client::init(json!({"rootUri":project.uri(""),
        "capabilities":{"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}}}));
    let request = c.recv();
    c.open(
        &main,
        &fs::read_to_string(project.0.join("main.cr")).unwrap(),
    );
    assert_eq!(request["method"], "client/registerCapability");
    let registration = &request["params"]["registrations"][0];
    assert_eq!(registration["method"], "workspace/didChangeWatchedFiles");
    let watchers = registration["registerOptions"]["watchers"]
        .as_array()
        .unwrap();
    for glob in ["**/*.cr", "**/*.ecr", "**/*.jbuilder", "**/shard.yml"] {
        assert!(watchers.iter().any(|w| w["globPattern"] == glob));
    }
    c.frame(&json!({"jsonrpc":"2.0","id":request["id"],"result":null}).to_string());
    assert_eq!(c.at(&main, "definition", 2, 5), json!([]));

    let file = "lib/user/src/user.cr";
    let user = project.write(file, USER);
    c.watched(&user, 1);
    assert_eq!(c.at(&main, "definition", 2, 5)[0]["uri"], user);
    project.write(file, format!("\n{USER}"));
    c.watched(&user, 2);
    assert_eq!(
        c.at(&main, "definition", 2, 5)[0]["range"]["start"]["line"],
        2
    );
    fs::remove_file(project.0.join(file)).unwrap();
    c.watched(&user, 3);
    assert_eq!(c.at(&main, "definition", 2, 5), json!([]));
    c.finish();
}

#[test]
fn rejected_watcher_registration_does_not_break_requests() {
    let project = Project::new();
    let main = project.write("main.cr", SOURCE);
    project.write("user.cr", USER);
    let mut c = Client::init(json!({"rootUri":project.uri(""),
        "capabilities":{"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}}}));
    let request = c.recv();
    c.open(
        &main,
        &fs::read_to_string(project.0.join("main.cr")).unwrap(),
    );
    c.frame(&json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601,"message":"unsupported"}}).to_string());
    assert_eq!(
        c.at(&main, "definition", 2, 5)[0]["uri"],
        project.uri("user.cr")
    );
    c.finish();
}

#[test]
fn project_snapshot_restores_references_and_refreshes_disk_changes() {
    let project = Project::new();
    let cache = Project::new();
    let caller = SOURCE.replace("  x.name", "  x.name\r\n  ECR.render(\"profile.ecr\")");
    let main = project.write("main.cr", &caller);
    let user = project.write("user.cr", USER);
    let view = project.write("profile.ecr", "💎 <%= x.name %>");
    let run = || {
        let mut client =
            Client::start_with(Command::new(MICROLITE).env("XDG_CACHE_HOME", &cache.0));
        client.call(
            "initialize",
            json!({"rootUri":project.uri(""), "initializationOptions":{"stdlibPath":false}}),
        );
        client.notify("initialized", json!({}));
        client.open(&main, &caller);
        let mut params = json!({"textDocument":{"uri":main},"position":{"line":2,"character":5},"newName":"display_name"});
        let edits = client.call("textDocument/rename", params.clone());
        params["context"] = json!({"includeDeclaration":true});
        let refs = client.call("textDocument/references", params);
        client.finish();
        (edits, refs)
    };
    let fresh = run();
    assert_eq!(fresh.0["documentChanges"].as_array().unwrap().len(), 3);
    assert!(
        fresh
            .1
            .as_array()
            .unwrap()
            .iter()
            .any(|loc| loc["uri"] == view)
    );
    let dir = fs::read_dir(cache.0.join("microlite/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = dir.join("index.bin");
    let original = fs::read(&path).unwrap();
    let written = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(run(), fresh);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), written);
    project.write("profile.ecr", "💎 <%= x.size %>");
    let changed = run();
    assert_eq!(changed.0["documentChanges"].as_array().unwrap().len(), 2);
    assert!(
        changed
            .1
            .as_array()
            .unwrap()
            .iter()
            .any(|loc| loc["uri"] == user)
    );
    assert_ne!(fs::read(&path).unwrap(), original);
    fs::remove_file(project.0.join("profile.ecr")).unwrap();
    assert_eq!(run(), changed);
    fs::write(&path, b"partial cache").unwrap();
    assert_eq!(run(), changed);
    assert!(fs::metadata(&path).unwrap().len() > 13);
}

#[test]
fn offline_expansions_are_supplied_at_launch_and_cannot_be_replaced_over_stdio() {
    let project = Project::new();
    let source = project.write("widget.cr", "class Widget\n  add_fields :price\nend\n");
    let text = "require \"./widget\"\nWidget.new.price(2)\n";
    let main = project.write("main.cr", text);
    let records = json!([[
        source,
        2,
        3,
        "Widget",
        "def price(count : Int32) : Float64; 1.0; end"
    ]]);
    project.write("records.json", records.to_string());
    let mut client = Client::start_with(
        Command::new(MICROLITE)
            .arg("--replay-expansions")
            .arg(project.0.join("records.json")),
    );
    let root = project.uri("");
    client.call(
        "initialize",
        json!({"rootUri":root,"initializationOptions":{"stdlibPath":false}}),
    );
    client.notify("initialized", json!({}));
    client.open(&main, text);
    assert_eq!(client.at(&main, "definition", 1, 12)[0]["uri"], source);
    client.frame(&json!({"jsonrpc":"2.0","id":"blocked","method":"microlite/beginExpansions","params":{"rootUri":root}}).to_string());
    assert_eq!(client.recv()["error"]["code"], -32601);
    client.notify("microlite/file", json!({"uri":source,"text":null}));
    assert_eq!(client.at(&main, "definition", 1, 12)[0]["uri"], source);
    client.finish();
}

#[test]
fn full_sync_reparse_matches_a_fresh_buffer_and_undo_at_utf16_positions() {
    let uri = "file:///copy.cr";
    let original = "def read(x : String)\r\n  \"💎\"; x\r\nend";
    let draft = original.replace("  \"💎\"; x", "  # shifted\r\n  copy = x\r\n  \"💎\"; copy");
    let column = "  \"💎\"; ".encode_utf16().count() as u32;
    let inspect = |c: &mut Client, line| {
        ["hover", "definition"].map(|method| c.at(uri, method, line, column))
    };
    let mut client = Client::init(json!({}));
    client.open(uri, original);
    let before = inspect(&mut client, 1);
    assert_eq!(before[0]["contents"]["value"], "x : String");
    // Full sync is advertised. A ranged notification must neither replace
    // the entire buffer with its fragment nor consume the next version.
    let at = json!({"line":1,"character":column});
    client.notify(
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":2},
        "contentChanges":[{"range":{"start":at,"end":at},"text":"copy = "}]}),
    );
    assert_eq!(inspect(&mut client, 1), before);
    client.change(uri, 2, &draft);
    let edited = inspect(&mut client, 3);
    assert_eq!(edited[0]["contents"]["value"], "copy : String");
    assert_eq!(edited[1][0]["range"]["start"]["line"], 2);
    let mut fresh = Client::init(json!({}));
    fresh.open(uri, &draft);
    assert_eq!(inspect(&mut fresh, 3), edited);
    fresh.finish();
    client.change(uri, 3, original);
    assert_eq!(inspect(&mut client, 1), before);
    client.finish();
}

#[test]
fn arbitrary_script_supplies_siblings_in_a_manifestless_workspace() {
    let project = Project::new();
    let source = "def card(x : User)\n  x.name\nend\n";
    let leaf = project.write("view.cr", source);
    let user = project.write("model.cr", USER);
    project.write("serve.cr", "require \"./model\"\nrequire \"./view\"");
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    c.open(&leaf, source);
    assert_eq!(c.at(&leaf, "definition", 1, 5)[0]["uri"], user);
    c.finish();
}

#[test]
fn watched_changes_respect_workspace_scan_exclusions() {
    let project = Project::new();
    let hidden = [
        ".cache/saved.cr",
        "src/.git/saved.cr",
        "node_modules/saved.cr",
    ]
    .map(|path| project.write(path, "class HiddenWatcher; end"));
    let mut c = Client::init(json!({"rootUri":project.uri("")}));
    let symbols = |c: &mut Client| c.call("workspace/symbol", json!({"query":"HiddenWatcher"}));
    assert_eq!(symbols(&mut c), json!([]));
    for uri in hidden {
        for kind in [1, 2] {
            c.watched(&uri, kind);
            assert_eq!(symbols(&mut c), json!([]), "{uri}");
        }
    }
    let visible = project.write("src/.cacheable/saved.cr", "class HiddenWatcher; end");
    c.watched(&visible, 1);
    assert_eq!(symbols(&mut c)[0]["location"]["uri"], visible);
    c.finish();
}
