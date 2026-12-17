use microlite::Server;
use serde_json::{Value, json};

fn disk(server: &mut Server, uri: &str, text: Option<&str>) {
    server.request(json!({"method":"microlite/file","params":{"uri":uri,"text":text}}));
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
        ("object", "class Object\n def not_nil!; self; end\nend"),
    ] {
        server.request(json!({"method":"microlite/stdlib","params":{
            "uri":format!("file:///sdk/{name}.cr"),"text":text
        }}));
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
