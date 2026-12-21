use microlite::Server;
use serde_json::{Value, json};

fn disk(server: &mut Server, uri: &str, text: Option<&str>) {
    server.index_source(uri, text, None);
}

fn open(server: &mut Server, uri: &str, text: &str) {
    server.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"version":1}}}));
}

fn at(server: &mut Server, uri: &str, method: &str, line: usize, character: usize) -> Value {
    let mut reply = server
        .request(
            json!({"id":"request","method":format!("textDocument/{method}"),
        "params":{"textDocument":{"uri":uri},"position":{"line":line,"character":character}}}),
        )
        .unwrap();
    assert_eq!(reply["id"], "request");
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].take()
}

const USER: &str = "class User\n  def name : String\n    \"x\"\n  end\nend\n";

#[test]
fn require_links_and_semantic_queries_agree_on_uri_encoding() {
    for base in [
        "file:///work%20space",
        "file:///c%3A/work",
        "vscode-remote://ssh-remote%2Bdev/work",
        "memfs:/work",
    ] {
        for (path, file) in [
            ("./user", "user.cr"),
            ("././user.cr", "user.cr"),
            ("./foo+bar", "foo%2Bbar.cr"),
            ("./foo@bar", "foo@bar.cr"),
            ("./a/../user", "user.cr"),
            ("./words and 空白", "words%20and%20%E7%A9%BA%E7%99%BD.cr"),
            ("./#what?", "%23what%3F.cr"),
            ("./literal%20space", "literal%2520space.cr"),
            ("./📚/*", "%F0%9F%93%9A/user.cr"),
            ("./📚/**", "%F0%9F%93%9A/sub/user.cr"),
            ("./models", "models/models.cr"),
        ] {
            let mut server = Server::default();
            let main = format!("{base}/main.cr");
            let other = format!("{base}/{file}");
            disk(&mut server, &other, Some(USER));
            open(
                &mut server,
                &main,
                &format!("require \"{path}\"\nUser.new.name\n"),
            );
            let linked = at(&mut server, &main, "definition", 0, 10);
            assert_eq!(linked[0]["uri"], other, "{path} in {main}");
            assert_eq!(linked[0]["range"]["start"], json!({"line":0,"character":0}));
            assert_eq!(at(&mut server, &main, "definition", 1, 11)[0]["uri"], other);
            assert_eq!(
                at(&mut server, &main, "hover", 1, 11)["contents"]["value"],
                "def name : String"
            );
            assert_eq!(
                at(&mut server, &main, "completion", 1, 9)[0]["label"],
                "name"
            );
        }
    }
}

#[test]
fn diamond_requires_deduplicate_declarations_and_ignore_other_authorities() {
    let mut server = Server::default();
    let uri = "mem://one/app/src/main.cr";
    open(
        &mut server,
        uri,
        "require \"./a\"\nrequire \"./b\"\nUser.new.name",
    );
    for child in ["a", "b"] {
        disk(
            &mut server,
            &format!("mem://one/app/src/{child}.cr"),
            Some("require \"../lib/user\"\n"),
        );
    }
    let user = "mem://one/app/lib/user.cr";
    disk(&mut server, "mem://two/app/lib/user.cr", Some(USER));
    assert_eq!(at(&mut server, uri, "definition", 2, 11), json!([]));
    disk(&mut server, user, Some(USER));
    let answer = at(&mut server, uri, "definition", 2, 11);
    assert_eq!(answer.as_array().unwrap().len(), 1);
    assert_eq!(answer[0]["uri"], user);
    disk(&mut server, user, None);
    assert_eq!(at(&mut server, uri, "definition", 2, 11), json!([]));
    assert_eq!(at(&mut server, uri, "hover", 2, 11), Value::Null);
    assert_eq!(at(&mut server, uri, "completion", 2, 9), json!([]));
}

#[test]
fn changing_the_import_itself_invalidates_every_provider_and_undo_restores_it() {
    let mut server = Server::default();
    let uri = "file:///repo/main.cr";
    disk(&mut server, "file:///repo/a.cr", Some(USER));
    disk(
        &mut server,
        "file:///repo/b.cr",
        Some(&USER.replace("name", "age")),
    );
    open(&mut server, uri, "");
    for (version, import, expected) in [
        (2, "a", "name"),
        (4, "b", "age"),
        (3, "a", "age"),
        (5, "a", "name"),
    ] {
        server.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":version},
            "contentChanges":[{"text":format!("require \"./{import}\"\nUser.new.name\n")}]}}));
        let target = if expected == "name" { "a" } else { "b" };
        assert_eq!(
            at(&mut server, uri, "definition", 0, 11)[0]["uri"],
            format!("file:///repo/{target}.cr")
        );
        assert_eq!(
            at(&mut server, uri, "definition", 1, 11)
                .as_array()
                .unwrap()
                .len(),
            usize::from(expected == "name")
        );
        assert_eq!(
            at(&mut server, uri, "hover", 1, 11).is_null(),
            expected != "name"
        );
        assert_eq!(
            at(&mut server, uri, "completion", 1, 9)[0]["label"],
            expected
        );
    }
}

#[test]
fn configured_entrypoints_use_the_same_uri_encoding_as_requires() {
    for boot in ["%2B", "+"] {
        let mut server = Server::default();
        server.request(json!({"method":"initialize","params":{"workspaceFolders":[
            {"uri":"file:///app", "microlite":{"entrypoints":[{"path":"src/空 + %.cr"}]}}
        ]}}));
        disk(
            &mut server,
            &format!("file:///app/src/%E7%A9%BA%20{boot}%20%25.cr"),
            Some("require \"./user\"\nrequire \"./main\"\n"),
        );
        disk(&mut server, "file:///app/src/user.cr", Some(USER));
        let main = "file:///app/src/main.cr";
        open(&mut server, main, "User.new.name");
        assert_eq!(
            at(&mut server, main, "definition", 0, 10)[0]["uri"],
            "file:///app/src/user.cr"
        );
    }
}

#[test]
fn editing_a_leaf_uses_the_entrypoint_and_declared_union_without_configuration() {
    let mut server = Server::default();
    server.request(
        json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}),
    );
    let main = "file:///app/src/views/page.cr";
    disk(
        &mut server,
        "file:///app/src/entrypoint.cr",
        Some("require \"../common/models\"\nrequire \"./views/*\""),
    );
    disk(
        &mut server,
        "file:///app/spec/unrelated.cr",
        Some("class App::Unrelated; end"),
    );
    let models = "file:///app/common/models.cr";
    disk(
        &mut server,
        models,
        Some(
            r#"module App
  abstract struct Context
    # Requested phrase.
    def query : String?; end
    def locale : String; end
  end
  struct First < Context
    def first_only; end
  end
  struct Second < Context
    def second_only; end
  end
end"#,
        ),
    );
    for (name, text) in [
        (
            "string",
            "class String\n def starts_with?(prefix : String); end\nend",
        ),
        (
            "nil",
            "struct Nil\n def not_nil! : NoReturn; raise \"nil\"; end\nend",
        ),
        ("object", "class Object\n def not_nil!; self; end\nend"),
    ] {
        server.index_stdlib(&format!("file:///sdk/{name}.cr"), Some(text), None);
    }
    let source = r#"struct App::Page
  def check(ctx)
    q = ctx.query.not_nil!
    if ctx.locale
      return
    else
      HERE
      if q.starts_with?("x")
        return
      end
    end
  end
  def relay(ctx)
    check(ctx)
  end
  def render(value : First)
    relay(value)
  end
  def render(value : Second)
    self.relay(value)
  end
end"#;
    open(&mut server, main, &source.replace("HERE", ""));
    // The two operations identify the shared protocol, independently
    // of the two subclasses forwarded into the helper.
    assert_eq!(
        at(&mut server, main, "hover", 2, 10)["contents"]["value"],
        "ctx : ~App::Context"
    );
    let source = source.replace("def check(ctx)", "def check(ctx : First | Second)");
    for (version, (expr, yes, no)) in [
        ("App::", "Context", "Unrelated"),
        ("ctx.", "query", "first_only"),
        ("ctx.qu", "query", "locale"),
        ("ctx.query.", "not_nil!", "starts_with?"),
        ("q.", "starts_with?", "locale"),
        ("ctx.", "locale", "second_only"),
    ]
    .into_iter()
    .enumerate()
    {
        server.request(json!({"method":"textDocument/didChange","params":{
            "textDocument":{"uri":main,"version":version+2},
            "contentChanges":[{"text":source.replace("HERE",expr)}]
        }}));
        let items = at(&mut server, main, "completion", 6, 6 + expr.len());
        let list = items.as_array().unwrap();
        assert!(list.iter().any(|i| i["label"] == yes), "{expr}: {items}");
        assert!(!list.iter().any(|i| i["label"] == no), "{expr}: {items}");
        if yes == "query" {
            assert_eq!(
                list.iter().find(|i| i["label"] == "query").unwrap()["documentation"]["value"],
                "Requested phrase."
            );
            assert_eq!(at(&mut server, main, "definition", 2, 14)[0]["uri"], models);
            assert_eq!(
                at(&mut server, main, "hover", 2, 10)["contents"]["value"],
                "ctx : App::First | App::Second"
            );
        }
    }
}

fn automatic() -> Server {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///w"}]}}));
    s
}

#[test]
fn suites_load_only_matched_specs_and_their_imports_in_each_shard() {
    let mut s = automatic();
    for (file, text) in [
        (
            "src/core.cr",
            "class Real; def call; end; end\nReal.new.mock",
        ),
        (
            "src/foo/spec/support.cr",
            "Real.new.mock\nFixture.new\nNested.new",
        ),
        (
            "spec/a_spec.cr",
            "require \"../src/core\"\nrequire \"../src/foo/spec/support\"\nReal.new.call",
        ),
        ("spec/b_spec.cr", "require \"./mock\"\nReal.new.call"),
        ("spec/mock.cr", "class Real; def mock; end; end"),
        ("spec/fixture.cr", "class Fixture; end"),
        ("sub/shard.yml", "name: sub"),
        ("sub/spec/c_spec.cr", "class Nested; end"),
    ] {
        disk(&mut s, &format!("file:///w/{file}"), Some(text));
    }
    let helper = "file:///w/src/foo/spec/support.cr";
    let core = "file:///w/src/core.cr";
    open(&mut s, helper, "Real.new.mock\nFixture.new\nNested.new");
    open(
        &mut s,
        core,
        "class Real; def call; end; end\nReal.new.mock",
    );
    for _ in 0..2 {
        assert_eq!(
            at(&mut s, helper, "definition", 0, 10)[0]["uri"],
            "file:///w/spec/mock.cr"
        );
        for line in [1, 2] {
            assert_eq!(at(&mut s, helper, "definition", line, 1), json!([]));
        }
        assert_eq!(at(&mut s, core, "definition", 1, 10), json!([]));
        assert!(
            !at(&mut s, core, "completion", 1, 9)
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["label"] == "mock")
        );
    }
    let refs=s.request(json!({"id":1,"method":"textDocument/references","params":{"textDocument":{"uri":core},"position":{"line":0,"character":17},"context":{"includeDeclaration":false}}})).unwrap();
    assert_eq!(refs["result"].as_array().unwrap().len(), 2, "{refs}");
    disk(&mut s, "file:///w/spec/b_spec.cr", None);
    assert_eq!(at(&mut s, helper, "definition", 0, 10), json!([]));
    disk(&mut s, "file:///w/spec/a_spec.cr", None);
    assert!(s.inspect_programs()["files"].get("spec/").is_none());
}

#[test]
fn provisional_programs_follow_globs_overlays_and_disk_under_the_editor() {
    let mut s = automatic();
    let leaf = "file:///w/leaf.cr";
    let root = "file:///w/arbitrary.cr";
    let model = "file:///w/models/a.cr";
    let source = "require \"./leaf\"\nrequire \"./models/*\"";
    s.begin_indexing();
    open(&mut s, leaf, "User.new");
    let find = |s: &mut Server| at(s, leaf, "definition", 0, 2);
    assert_eq!(find(&mut s), json!([]));
    disk(&mut s, root, Some(source));
    disk(&mut s, model, Some(USER));
    assert_eq!(find(&mut s)[0]["uri"], model);
    open(&mut s, root, source);
    let change = |s: &mut Server, version: i32, text: &str| {
        s.request(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":root,"version":version},"contentChanges":[{"text":text}]}}));
    };
    change(&mut s, 2, "");
    s.finish_indexing(true);
    assert_eq!(find(&mut s), json!([]));
    change(&mut s, 3, source);
    assert_eq!(find(&mut s)[0]["uri"], model);
    disk(&mut s, model, None);
    assert_eq!(find(&mut s), json!([]));
    disk(&mut s, model, Some(USER));
    disk(&mut s, root, Some(""));
    assert_eq!(find(&mut s)[0]["uri"], model);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":root}}}));
    assert_eq!(find(&mut s), json!([]));
}

#[test]
fn shared_calls_navigate_each_binary_without_merging_their_members() {
    let mut s = automatic();
    let leaf = "file:///w/shared.cr";
    let text = "class Item; end\n\"💎\"; Item.new.cost";
    let paths = ["file:///w/alpha.cr", "file:///w/beta.cr"];
    for (uri, name) in paths.into_iter().zip(["cheap", "expensive"]) {
        let src = format!(
            "require \"./shared\"\nclass Item\n def cost; 1; end\n def {name}; end\nend\nItem.new.cost"
        );
        open(&mut s, uri, &src);
    }
    open(&mut s, leaf, text);
    s.begin_indexing();
    let provisional = at(&mut s, leaf, "definition", 1, 16);
    assert_eq!(provisional.as_array().unwrap().len(), 1);
    assert_eq!(provisional[0]["uri"], paths[0]);
    s.finish_indexing(true);
    for _ in 0..2 {
        for (uri, yes, no) in [
            (paths[1], "expensive", "cheap"),
            (paths[0], "cheap", "expensive"),
        ] {
            let defs = at(&mut s, uri, "definition", 5, 10);
            assert_eq!(defs[0]["uri"], uri);
            assert_eq!(defs.as_array().unwrap().len(), 1);
            let items = at(&mut s, uri, "completion", 5, 9);
            let has = |name: &str| {
                items
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["label"] == name)
            };
            assert!(has(yes) && !has(no), "{items}");
        }
        let hits = at(&mut s, leaf, "definition", 1, 16);
        assert_eq!(
            hits.as_array()
                .unwrap()
                .iter()
                .map(|h| h["uri"].as_str().unwrap())
                .collect::<Vec<_>>(),
            paths
        );
        let classes = at(&mut s, leaf, "definition", 1, 8);
        let classes = classes.as_array().unwrap();
        assert_eq!(classes.len(), 3);
        assert_eq!(classes.iter().filter(|c| c["uri"] == leaf).count(), 1);
    }
}

#[test]
fn manifest_targets_and_macro_tools_remain_separate_in_nested_shards() {
    let mut s = automatic();
    for owner in ["one", "two"] {
        for (name, text) in [
            (
                "shard.yml",
                "name: renamed\ntargets:\n  api:\n    main: src/api.cr\n  jobs:\n    main: src/jobs.cr",
            ),
            (
                "src/api.cr",
                "require \"./common\"\n{{ run(\"./generator.cr\") }}",
            ),
            ("src/jobs.cr", "require \"./common\""),
            ("src/generator.cr", "class Generator; end"),
            ("src/common.cr", "class Common; end"),
            ("spec/first_spec.cr", "require \"../src/common\""),
            ("lib/dependency/shard.yml", "name: dependency"),
            ("lib/dependency/src/dependency.cr", "class Vendor; end"),
        ] {
            disk(&mut s, &format!("file:///w/{owner}/{name}"), Some(text));
        }
    }
    let report = s.inspect_programs();
    let files = &report["files"];
    for owner in ["one", "two"] {
        let members = |name: &str| &files[format!("{owner}/{name}")]["memberships"];
        assert_eq!(
            members("src/common.cr"),
            &json!([
                format!("{owner}/src/api.cr"),
                format!("{owner}/src/jobs.cr"),
                format!("{owner}/spec/")
            ])
        );
        assert_eq!(
            members("src/generator.cr"),
            &json!([format!("{owner}/src/generator.cr")])
        );
        assert_eq!(members("lib/dependency/src/dependency.cr"), &json!([]));
    }
    assert!(s.macro_requests().is_empty());
}
