//! Exercise the real, newline-delimited MCP transport including edits on disk.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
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

struct Client {
    root: PathBuf,
    child: Child,
    replies: mpsc::Receiver<String>,
}

impl Client {
    fn start(explicit: bool) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "microlite mcp 💎 {}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut command = Command::new(MICROLITE);
        command
            .arg("--mcp")
            .env("MICROLITE_STDLIB_PATH", root.join("missing-sdk"));
        if explicit {
            command.arg(&root);
        } else {
            command.current_dir(&root);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            root,
            child,
            replies,
        }
    }

    fn write(&self, path: &str, text: &str) -> String {
        let file = self.root.join(path);
        fs::write(&file, text).unwrap();
        Url::from_file_path(file).unwrap().into()
    }

    fn send(&mut self, text: impl std::fmt::Display) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{text}\r").unwrap();
    }

    fn reply(&self) -> Value {
        let line = self
            .replies
            .recv_timeout(Duration::from_secs(5))
            .expect("no MCP response");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        reply
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":"req","method":method,"params":params}));
        let reply = self.reply();
        assert_eq!(reply["id"], "req", "{reply}");
        reply
    }

    fn initialize(&mut self, version: &str) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":7,"method":"initialize","params":{
            "protocolVersion":version,"capabilities":{},"clientInfo":{"name":"test","version":"0"}
        }}));
        let reply = self.reply();
        assert_eq!(reply["id"], 7);
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        reply["result"].clone()
    }

    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request("tools/call", json!({"name":name,"arguments":arguments}));
        assert!(
            reply.get("error").is_none() && reply["result"]["isError"] != true,
            "{name}: {reply}"
        );
        let content = &reply["result"]["content"];
        assert_eq!(content.as_array().unwrap().len(), 1, "{content}");
        assert_eq!(content[0]["type"], "text");
        serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.child.stdin.take();
        let status = self.child.wait().unwrap();
        fs::remove_dir_all(&self.root).unwrap();
        if !std::thread::panicking() {
            assert!(status.success());
            assert!(self.replies.try_recv().is_err(), "unexpected MCP message");
        }
    }
}

#[test]
fn handshakes_lists_readonly_tools_and_recovers_from_malformed_or_oversized_requests() {
    let mut c = Client::start(false);
    c.send("{");
    assert_eq!(c.reply()["error"]["code"], -32700);
    c.send("!".repeat(1024 * 1024 + 10));
    assert_eq!(c.reply()["error"]["code"], -32600);
    assert_eq!(c.request("tools/list", json!({}))["error"]["code"], -32002);
    let result = c.initialize("future");
    assert_eq!(result["serverInfo"]["name"], "microlite");
    assert_eq!(result["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(result["protocolVersion"], "2025-11-25");
    assert_eq!(result["capabilities"], json!({"tools":{}}));
    let response = c.request("tools/list", json!({}));
    let tools = response["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 13);
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert!(tool["inputSchema"]["required"].is_array());
    }
    c.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":0}}));
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
    assert_eq!(c.request("initialize", json!({}))["error"]["code"], -32600);
}

#[test]
fn queries_project_graph_templates_and_utf16_positions_and_refreshes_disk_sources() {
    let mut c = Client::start(true);
    assert_eq!(c.initialize("2025-06-18")["protocolVersion"], "2025-06-18");
    c.write(".microlite.json", r#"{"entrypoints":[{"path":"other.cr"},{"name":"dev","path":"boot.cr","flags":["dev"],"crystalVersion":"1.21.0"}],"activeEntrypoint":"dev"}"#);
    c.write(
        "boot.cr",
        "{% if flag?(:dev) && compare_versions(Crystal::VERSION, \"1.22.0\") < 0 %}\nrequire \"./user\"\n{% end %}\nrequire \"./page\"\n",
    );
    let user = c.write(
        "user.cr",
        "class User\n  def name : String; \"hi\"; end\nend\n",
    );
    let page = c.write(
        "page.cr",
        "def greet(x : User)\r\n  \"💎\"; x.name\r\nend\r\n",
    );
    let cursor = json!({"path":"page.cr","line":2,"column":11});
    assert_eq!(
        c.tool("hover", cursor.clone())["contents"]["value"],
        "def name : String"
    );
    let definition = c.tool("definition", cursor.clone());
    assert_eq!(definition[0]["uri"], user);
    assert_eq!(
        definition[0]["range"]["start"],
        json!({"line":1,"character":6})
    );
    let refs = c.tool("references", cursor.clone());
    assert!(refs.as_array().unwrap().contains(&definition[0]), "{refs}");
    assert!(
        refs.as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["uri"] == page
                && entry["range"]["start"] == json!({"line":1,"character":10})),
        "{refs}"
    );
    assert_eq!(c.tool("completion", cursor.clone())[0]["label"], "name");
    assert_eq!(
        c.tool("symbols", json!({"path":"page.cr"}))[0]["name"],
        "greet"
    );
    c.write("nested.cr", "class Shelf\n  def books; end\nend\n");
    assert_eq!(
        c.tool("symbols", json!({"path":"nested.cr"}))[0]["children"][0]["name"],
        "books"
    );

    c.write(
        "view.html.ecr",
        "<% def find(q : String, limit : Int32); end %>\r\n🌗 <b><%-= find(\"🔍\", 2) -%></b>",
    );
    let view = json!({"path":"view.html.ecr"});
    assert_eq!(c.tool("diagnostics", view.clone())["items"], json!([]));
    let hints = c.tool("inlay_hints", view);
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["label"] == "limit:" && h["position"] == json!({"line":1,"character":22})),
        "{hints}"
    );
    let call = json!({"path":"view.html.ecr","line":2,"column":23});
    assert_eq!(c.tool("signature_help", call)["activeParameter"], 1);
    c.write("view.html.ecr", "<%= find(1, 2)");
    let report = c.tool("diagnostics", json!({"path":"view.html.ecr"}));
    assert!(
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "unclosed-ecr"),
        "{report}"
    );

    c.write(
        "user.cr",
        "class User\n  def nickname : String; \"hello\"; end\nend\n",
    );
    assert_eq!(c.tool("definition", cursor.clone()), json!([]));
    assert_eq!(c.tool("completion", cursor.clone())[0]["label"], "nickname");
    fs::remove_file(c.root.join("user.cr")).unwrap();
    assert_eq!(c.tool("completion", cursor), json!([]));
}

#[test]
fn rejects_paths_outside_root_arbitrary_methods_and_bad_tool_arguments() {
    let mut c = Client::start(false);
    c.initialize("2025-11-25");
    c.write("main.cr", "def hello; end\n");
    c.write("secret.txt", "def secret; end\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(c.root.join("secret.txt"), c.root.join("linked.cr")).unwrap();
    for path in [
        ".",
        "secret.txt",
        "../main.cr",
        "linked.cr",
        ".git/ghost.cr",
        c.root.join("main.cr").to_str().unwrap(),
    ] {
        let r = c.request(
            "tools/call",
            json!({"name":"symbols","arguments":{"path":path}}),
        );
        assert_eq!(r["result"]["isError"], true, "{path}: {r}");
        assert!(!r.to_string().contains("def secret"));
    }
    for (tool, args) in [
        ("textDocument/didOpen", json!({"path":"main.cr"})),
        ("hover", json!({"path":"main.cr","line":0,"column":1})),
        ("completion", json!({"path":"main.cr","line":1})),
        ("symbols", json!({"path":"main.cr","root":".."})),
    ] {
        let r = c.request("tools/call", json!({"name":tool,"arguments":args}));
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(
        c.request("textDocument/didOpen", json!({}))["error"]["code"],
        -32601
    );
    assert_eq!(
        c.tool("symbols", json!({"path":"./main.cr"}))[0]["name"],
        "hello"
    );
}

#[test]
fn reports_a_partial_index_and_drops_unreadable_declarations() {
    let mut c = Client::start(false);
    c.initialize("2025-11-25");
    c.write("user.cr", "class User; end");
    c.write("main.cr", "require \"./user\"\nUser.new\n");
    let cursor = json!({"path":"main.cr","line":2,"column":1});
    assert_eq!(
        c.tool("definition", cursor.clone())
            .as_array()
            .unwrap()
            .len(),
        1
    );
    fs::write(c.root.join("user.cr"), [0xff]).unwrap();
    let r = c.request(
        "tools/call",
        json!({"name":"definition","arguments":cursor}),
    );
    assert_eq!(r["result"]["content"][0]["text"], "[]");
    assert!(
        r["result"]["content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("Partial workspace index")
    );
}

#[test]
fn generated_methods_inherited_through_an_alias() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    let template = c.write(
        "base.cr",
        r#"alias K::Component = K::RT::Component
module K::RT
  abstract class Component
    macro def_input(expr)
      def read_{{expr.var}}(msg : String)
        {{expr.type}}.new
      end
    end
  end
end"#,
    );
    let file = c.write(
        "main.cr",
        r#"require "./base"
class K::Query; end
class K::Widget < K::Component
  def_input input : Query
  def run(msg : String)
    query = read_input(msg)
  end
end"#,
    );
    let by_name = c.tool("inspect_symbol", json!({"symbol":"K::Widget#read_input"}));
    assert_eq!(
        by_name["generated_by"]["macro"]["path"], "base.cr",
        "{by_name}"
    );
    assert_eq!(by_name["references"], 1, "{by_name}");
    let refs = c.tool(
        "references",
        json!({"symbol":"K::Widget#read_input","compact":true}),
    );
    assert_eq!(refs["by_file"]["main.cr"][0]["line"], 6, "{refs}");
    let callers = c.tool(
        "call_hierarchy",
        json!({"symbol":"K::Widget#read_input","direction":"incoming"}),
    );
    assert_eq!(callers["edges"][0]["caller"], "K::Widget#run", "{callers}");
    assert_eq!(by_name["macro_origin"], "live");
    let args = json!({"path":"main.cr","line":6,"column":15});
    let def = c.tool("definition", args.clone());
    assert_eq!(def[0]["uri"], file, "{def}");
    assert_eq!(def[0]["range"]["start"]["line"], 3);
    assert_eq!(def[1]["uri"], template, "{def}");
    assert_eq!(def[1]["range"]["start"]["line"], 3);
    let hover = c.tool("hover", args);
    assert_eq!(
        hover["contents"]["value"],
        "def read_input(msg : String) : K::Query"
    );
    assert_eq!(
        c.tool("definition", json!({"path":"main.cr","line":4,"column":5}))[0]["uri"],
        template
    );
}

#[test]
fn generated_method_preserves_generic_calls_on_projected_receivers() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class K::Query; end
class K::Data
  def cast(typ : T.class) : T forall T
    typ.new
  end
end
class K::Message
  getter data : Data
end
class K::Widget
  macro def_input(expr)
    def read_{{expr.var}}(msg : Message)
      msg.data.cast({{expr.type}})
    end
  end
  def_input input : Query
  def run(msg : Message)
    query = read_input(msg)
  end
end"#,
    );
    let hover = c.tool("hover", json!({"path":"main.cr","line":18,"column":15}));
    assert_eq!(
        hover["contents"]["value"],
        "def read_input(msg : Message) : K::Query"
    );
}

#[test]
fn batches_share_a_workspace_and_isolate_errors() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        ".microlite.json",
        r#"{"entrypoints":[{"name":"app","path":"main.cr"}]}"#,
    );
    c.write("main.cr", "class Example; end\nExample.new");
    c.write("other.cr", "class Other; end");
    let answers = c.tool(
        "batch",
        json!({"requests":[
            {"operation":"workspace_status","path":"main.cr"},
            {"operation":"workspace_status","path":"other.cr"},
            {"operation":"batch"},
            {"operation":"symbols","path":"../outside.cr"},
            {"operation":"definition","id":"target","path":"main.cr","line":2,"column":1}
        ]}),
    );
    assert_eq!(
        answers[0]["result"]["program"]["connected"], true,
        "{answers}"
    );
    assert_eq!(
        answers[1]["result"]["program"]["connected"], false,
        "{answers}"
    );
    assert!(answers[2]["error"].is_string() && answers[3]["error"].is_string());
    assert_eq!(answers[4]["id"], "target");
    assert_eq!(answers[4]["result"][0]["range"]["start"]["line"], 0);
    assert_eq!(c.tool("workspace_status", json!({}))["root"], json!(c.root));
}

#[test]
fn workspace_status_reports_discovered_source_entrypoints() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    fs::create_dir(c.root.join("src")).unwrap();
    fs::create_dir(c.root.join("bench")).unwrap();
    c.write(
        "shard.yml",
        "name: sample\nversion: 0.1.0\ntargets:\n  app:\n    main: src/cli.cr\n",
    );
    c.write("src/cli.cr", "require \"./helper\"\nrun");
    c.write("src/helper.cr", "def run; end");
    c.write("src/worker.cr", "puts 1");
    c.write("bench/b.cr", "puts 1");

    let status = c.tool("workspace_status", json!({}));
    assert_eq!(
        status["program"]["entrypoints"],
        json!(["bench/b.cr", "src/cli.cr", "src/worker.cr"]),
        "{status}"
    );
    assert_eq!(status["program"]["discovery"], true);
    let member = c.tool("workspace_status", json!({"path":"src/helper.cr"}));
    assert_eq!(member["program"]["program_root"], "src/cli.cr");
    assert_eq!(member["program"]["connected"], true);
}

#[test]
fn workspace_status_preserves_explicit_entrypoints() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        ".microlite.json",
        r#"{"entrypoints":[{"name":"app","path":"app.cr"}]}"#,
    );
    c.write("app.cr", "puts 1");
    c.write("other.cr", "puts 2");

    let status = c.tool("workspace_status", json!({}));
    assert_eq!(
        status["program"]["entrypoints"],
        json!(["./app.cr"]),
        "{status}"
    );
    assert_eq!(status["program"]["discovery"], false);
}

#[test]
fn inspects_names_and_counts_only_uses() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class K::A
  # Conversion factor
  getter rate : Float64
  def self.match
    42
  end
end
class Other
  getter rate : Bool
end
K::A.new.rate
K::A.new.rate
Other.new.rate
"#,
    );
    let result = c.tool("inspect_symbol", json!({"symbol":"K::A#rate"}));
    assert_eq!(result["kind"], "getter", "{result}");
    assert_eq!(result["type"], "Float64", "{result}");
    assert_eq!(result["declared"], true);
    assert_eq!(result["macro_origin"], "provisional");
    assert_eq!(result["references"], 2, "{result}");
    assert_eq!(result["definitions"][0]["line"], 3);
    let at = c.tool(
        "inspect_symbol",
        json!({"path":"main.cr","line":11,"column":11}),
    );
    assert_eq!(at["symbol"], "K::A#rate", "{at}");
    assert_eq!(at["documentation"], "Conversion factor", "{at}");
    let refs = c.tool(
        "references",
        json!({"symbol":"K::A#rate","compact":true,"snippets":true}),
    );
    assert_eq!(
        refs["by_file"]["main.cr"][1],
        json!({"line":12,"column":10,"snippet":"K::A.new.rate"}),
        "{refs}"
    );
    let ambiguous = c.tool("hover", json!({"path":"main.cr","symbol":"rate"}));
    assert_eq!(ambiguous["count"], 2, "{ambiguous}");
    let decl = c.tool("definition", json!({"symbol":"K::A.match"}));
    assert_eq!(decl[0]["range"]["start"]["line"], 3);
    let invalid = c.tool(
        "inspect_symbol",
        json!({"path":"main.cr","line":99,"column":1}),
    );
    assert_eq!(invalid["status"], "invalid_position", "{invalid}");
}

#[test]
fn connects_backing_fields_and_constructor_labels_without_merging_references() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"@[Jinja::Attributes]
struct Invoke
  include JSON::Serializable
  include Jinja::Object::Auto
  getter site_bang : Bool
  def initialize(@site_bang = false); end
  def test; @site_bang; end
end
struct Other
  getter site_bang : Bool
  def initialize(@site_bang = false); end
end
Invoke.new(site_bang: true).site_bang
Other.new(site_bang: true).site_bang
"#,
    );
    let result = c.tool("inspect_symbol", json!({"symbol":"Invoke#site_bang"}));
    let related = &result["related"];
    let items = related["locations"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{result}");
    assert_eq!(items[0]["role"], "constructor_parameter");
    assert_eq!(items[1]["role"], "instance_variable");
    assert_eq!(items[2]["role"], "named_argument");
    assert_eq!(items[2]["location"]["line"], 13);
    assert_eq!(
        related["rename_warnings"].as_array().unwrap().len(),
        3,
        "{related}"
    );
    assert_eq!(result["references"], 1, "{result}");
}

#[test]
fn field_relationships_follow_storage_independent_of_reader_spelling() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class Widget
  property active
  def initialize(@active : Bool); end
  def enabled?
    @active
  end
  def unrelated
    !@active
  end
end
Widget.new(active: true).enabled?
"#,
    );
    for method in ["active", "enabled?", "active="] {
        let r = c.tool(
            "inspect_symbol",
            json!({"symbol":format!("Widget#{method}")}),
        );
        assert_eq!(r["related"]["field"], "@active", "{r}");
        assert_eq!(
            r["related"]["locations"][0]["role"],
            "constructor_parameter"
        );
    }
    let other = c.tool("inspect_symbol", json!({"symbol":"Widget#unrelated"}));
    assert!(other["related"].is_null(), "{other}");
}

#[test]
fn follows_external_parameter_names_and_arbitrary_exposure_markers() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"@[Wire::Fields("v1")]
class Packet
  include Renderable
  getter payload : String
  def initialize(body @payload : String); end
end
Packet.new(body: "hello")
"#,
    );
    let result = c.tool("inspect_symbol", json!({"symbol":"Packet#payload"}));
    let related = &result["related"];
    assert!(
        related["locations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["role"] == "named_argument" && v["location"]["line"] == 7),
        "{related}"
    );
    let warnings = related["rename_warnings"].to_string();
    assert!(
        warnings.contains("Wire::Fields") && warnings.contains("Renderable"),
        "{warnings}"
    );
}

#[test]
fn projected_calls_use_argument_slots_and_distinguish_constants_from_types() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class Output; end
DEFAULT = 2
class Decoder
  def convert(count : Int32, into : T.class) : T forall T
    into.new
  end
end
class Service
  def decode(decoder : Decoder)
    decoder.convert(into: Output, count: DEFAULT)
  end
end
Service.new.decode(Decoder.new)
"#,
    );
    let hover = c.tool("hover", json!({"path":"main.cr","line":13,"column":15}));
    assert_eq!(
        hover["contents"]["value"], "def decode(decoder : Decoder) : Output",
        "{hover}"
    );
}

#[test]
fn call_hierarchy_tracks_method_identity_and_bounds_recursion() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class Runner
  def run
    helper(1)
  end
  def helper(n)
    finish
  end
  def finish
    run
  end
  def invalid
    helper(1,2)
  end
  def local
    helper = 3
    helper
  end
end"#,
    );
    let out = c.tool("call_hierarchy", json!({"symbol":"Runner#run","depth":2}));
    assert_eq!(out["edges"][0]["callee"], "Runner#helper", "{out}");
    assert_eq!(out["edges"][1]["callee"], "Runner#finish", "{out}");
    assert_eq!(out["edges"].as_array().unwrap().len(), 2);
    let invalid = c.tool("call_hierarchy", json!({"symbol":"Runner#invalid"}));
    assert_eq!(invalid["edges"], json!([]), "{invalid}");
    let inc = c.tool(
        "call_hierarchy",
        json!({"symbol":"Runner#helper","direction":"incoming"}),
    );
    assert_eq!(inc["edges"][0]["caller"], "Runner#run", "{inc}");
    assert_eq!(inc["edges"].as_array().unwrap().len(), 1);
}

#[test]
fn impact_reports_direct_restrictions_and_operations() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class Sample
  def value : Int32; 1; end
  def consume(n : Int32); end
  def run
    consume(value)
    local : Int32 | String = value
    value + 1
    value.render
  end
  def consume(n : String); end
end"#,
    );
    let result = c.tool(
        "type_impact",
        json!({"symbol":"Sample#value","proposed_type":"String"}),
    );
    let uses = &result["impact"]["consumers"];
    assert_eq!(uses[0]["matches_restriction"], false, "{result}");
    assert_eq!(uses[1]["matches_restriction"], true, "{uses}");
    assert_eq!(uses[2]["operation"], "+", "{uses}");
    assert_eq!(uses[3]["operation"], "render", "{uses}");
}

#[test]
fn workspace_refresh_tracks_replacements_nested_membership_and_exclusions() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    fs::create_dir(c.root.join("nested")).unwrap();
    c.write(
        "main.cr",
        "require \"./nested/model\"\nv = Model.new.value\nv",
    );
    let status = |c: &mut Client| {
        c.tool("workspace_status", json!({}))["files"]
            .as_u64()
            .unwrap()
    };
    let hover = |c: &mut Client| {
        c.tool("hover", json!({"path":"main.cr","line":3,"column":1}))["contents"]["value"].clone()
    };
    assert_eq!(status(&mut c), 1);
    c.write(
        "nested/model.cr",
        "class Model; def value : Int32; 1; end; end",
    );
    assert_eq!(hover(&mut c), "v : Int32");
    c.write(
        "nested/model.cr",
        "class Model; def value : Int64; 1; end; end",
    );
    assert_eq!(hover(&mut c), "v : Int64");
    c.write("nested/temp", "class Model; def value : UInt8; 1; end; end");
    fs::rename(c.root.join("nested/temp"), c.root.join("nested/model.cr")).unwrap();
    assert_eq!(hover(&mut c), "v : UInt8");
    fs::rename(c.root.join("nested"), c.root.join(".cache")).unwrap();
    assert_eq!(status(&mut c), 1);
    c.write(".cache/ignored.cr", "class Hidden; end");
    assert_eq!(status(&mut c), 1);
    fs::rename(c.root.join(".cache"), c.root.join("nested")).unwrap();
    assert_eq!(status(&mut c), 3);
    assert_eq!(hover(&mut c), "v : UInt8");
}

#[test]
fn inspection_identifies_the_specialization_used_for_navigation() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    let source = "class Pool(T)\n  @idle = [] of T\n  def run\n    copy = @idle\n    copy\n  end\nend\nclass User; end\nclass Client\n  @pool : Pool(User)\nend";
    c.write("main.cr", source);
    let args = json!({"path":"main.cr","line":5,"column":6});
    let answer = c.tool("inspect_symbol", args.clone());
    assert_eq!(answer["specialization"], "Pool(User)", "{answer}");
    assert_eq!(answer["type_source"], "specialization");
    assert_eq!(answer["type"], "Array(User)");
    c.write(
        "main.cr",
        &format!("{source}\nclass Other\n  @other : Pool(String) | Bool\nend"),
    );
    let answer = c.tool("inspect_symbol", args);
    assert!(answer.get("specialization").is_none(), "{answer}");
    assert_eq!(answer["type"], "Array(T)");
    assert_eq!(answer["type_source"], "inferred");
}

#[test]
fn generated_calls_sharing_a_span_keep_the_selected_overload() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class Reader
  macro expose(name)
    def {{name.id}}(n : Int32) : Int32; n; end
    def {{name.id}}(s : String) : String; s; end
  end
  expose read
  def run
    read(1)
    read("ok")
  end
end"#,
    );
    let args = json!({"path":"main.cr","line":9,"column":6});
    let answer = c.tool("inspect_symbol", args.clone());
    assert_eq!(
        answer["signature"], "def read(s : String) : String",
        "{answer}"
    );
    assert_eq!(answer["references"], 1, "{answer}");
    let uses = c.tool("references", args);
    assert_eq!(uses.as_array().unwrap().len(), 2, "{uses}");
    let other = c.tool(
        "references",
        json!({"path":"main.cr","line":8,"column":6,"compact":true}),
    );
    assert_eq!(other["references"], 1, "{other}");
    assert_eq!(other["by_file"]["main.cr"][0]["line"], 8, "{other}");
}

#[test]
fn outgoing_calls_include_exception_clauses() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class Runner
  def started; end
  def failed; end
  def completed; end
  def finished; end

  def run
    started
  rescue
    failed
  else
    completed
  ensure
    finished
  end
end"#,
    );
    let result = c.tool("call_hierarchy", json!({"symbol":"Runner#run"}));
    let edges = result["edges"].as_array().unwrap();
    for (method, line) in [
        ("started", 8),
        ("failed", 10),
        ("completed", 12),
        ("finished", 14),
    ] {
        assert!(
            edges.iter().any(|edge| {
                edge["callee"] == format!("Runner#{method}") && edge["site"]["line"] == line
            }),
            "missing {method}: {result}"
        );
    }
    let incoming = c.tool(
        "call_hierarchy",
        json!({"symbol":"Runner#finished","direction":"incoming"}),
    );
    assert_eq!(incoming["edges"][0]["caller"], "Runner#run");
}

#[test]
fn outgoing_calls_include_shorthand_block_methods() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"class Item
  def label : String
    "x"
  end
end

class Bag
  def with_item(& : Item -> String) : String
    yield Item.new
  end
end

def labels
  Bag.new.with_item(&.label)
end"#,
    );
    let incoming = c.tool(
        "call_hierarchy",
        json!({"symbol":"Item#label","direction":"incoming"}),
    );
    assert_eq!(incoming["edges"][0]["caller"], "labels", "{incoming}");
    let outgoing = c.tool("call_hierarchy", json!({"symbol":"labels"}));
    assert!(
        outgoing["edges"].as_array().unwrap().iter().any(|edge| {
            edge["callee"] == "Item#label"
                && edge["site"] == incoming["edges"][0]["site"]
                && edge["site"]["line"] == 14
        }),
        "{outgoing}"
    );
}

#[test]
fn outgoing_calls_include_default_arguments() {
    let mut c = Client::start(true);
    c.initialize("2025-11-25");
    c.write(
        "main.cr",
        r#"def dflt : Int32
  1
end

def helper : Int32
  1
end

def defaults(x = dflt, y : Int32 = 1 + dflt)
  helper
end"#,
    );
    let outgoing = c.tool("call_hierarchy", json!({"symbol":"defaults"}));
    let edges = outgoing["edges"].as_array().unwrap();
    let sites = |edges: &[Value], key: &str, name: &str| -> Vec<Value> {
        edges
            .iter()
            .filter(|edge| edge[key] == name)
            .map(|edge| edge["site"].clone())
            .collect()
    };
    for (name, count) in [("dflt", 2), ("helper", 1)] {
        let incoming = c.tool(
            "call_hierarchy",
            json!({"symbol":name,"direction":"incoming"}),
        );
        let callers = sites(incoming["edges"].as_array().unwrap(), "caller", "defaults");
        assert_eq!(callers.len(), count, "{incoming}");
        assert_eq!(sites(edges, "callee", name), callers, "{outgoing}");
    }
}
