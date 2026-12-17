//! Resolve accepted path edits through the same public API as the editor.
use microlite::Server;
use serde_json::{Value, json};

const MAIN: &str = "file:///app/src/main.cr";

fn add(s: &mut Server, uri: &str) {
    s.request(json!({"method":"microlite/file","params":{"uri":uri,"text":"class User; end"}}));
}

fn open(s: &mut Server, uri: &str, text: &str) {
    s.request(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}));
}

fn query(s: &mut Server, uri: &str, marked: &str, method: &str) -> Value {
    let (left, right) = marked.split_once('¦').unwrap();
    open(s, uri, &format!("{left}{right}"));
    let mut reply=s.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{
        "textDocument":{"uri":uri},
        "position":{"line":left.matches('\n').count(),"character":left.rsplit('\n').next().unwrap().encode_utf16().count()}
    }})).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].take()
}

fn complete(s: &mut Server, source: &str) -> Value {
    query(s, MAIN, source, "completion")
}

fn labels(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect()
}

fn resolves(s: &mut Server, path: &str, uri: &str) {
    let result = query(s, MAIN, &format!("require \"¦{path}\""), "definition");
    assert_eq!(result.as_array().unwrap().len(), 1, "{path}: {result}");
    assert_eq!(result[0]["uri"], uri, "{path}");
}

#[test]
fn relative_path_replaces_the_whole_literal_without_overwriting_quotes_or_comments() {
    let mut s = Server::default();
    let user = "file:///app/src/user.cr";
    add(&mut s, user);
    open(&mut s, user, "class User; end");
    add(&mut s, MAIN);
    add(&mut s, "file:///app/src/user.txt");
    add(&mut s, "file:///elsewhere/src/user.cr");
    let result = complete(&mut s, "require \"./us¦eless\" # keep");
    assert_eq!(labels(&result), ["./user"]);
    assert_eq!(result[0]["kind"], 17);
    assert_eq!(
        result[0]["textEdit"],
        json!({
            "newText":"./user","range":{"start":{"line":0,"character":9},"end":{"line":0,"character":18}}
        })
    );
    assert_eq!(labels(&complete(&mut s, "require \"¦\"")), ["./user"]);
    assert_eq!(complete(&mut s, "require \"us¦\""), json!([]));
    resolves(&mut s, "./user", user);
}

#[test]
fn unfinished_paths_close_the_quote_on_the_current_line_only() {
    let mut s = Server::default();
    add(&mut s, "file:///app/src/user.cr");
    for source in [
        "require \"¦",
        "require \"./u¦\r\nUser.new",
        "require \"./u¦\nrequire \"./other\"",
    ] {
        let items = complete(&mut s, source);
        assert_eq!(labels(&items), ["./user"], "{source}");
        assert_eq!(items[0]["textEdit"]["newText"], "./user\"");
        assert_eq!(items[0]["textEdit"]["range"]["end"]["line"], 0);
    }
}

#[test]
fn package_paths_are_resolved_in_the_current_workspaces_lib_and_indexed_sdk() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}));
    let web = "file:///app/lib/web/src/web.cr";
    let route = "file:///app/lib/web/src/web/route.cr";
    let pages = "file:///app/lib/web/src/pages.cr";
    let builder = "file:///sdk/string/builder.cr";
    for key in [
        web,
        route,
        pages,
        "file:///other/lib/web/src/web/foreign.cr",
    ] {
        add(&mut s, key);
    }
    s.request(
        json!({"method":"microlite/stdlib","params":{"uri":builder,"text":"class Builder; end"}}),
    );
    assert_eq!(
        labels(&complete(&mut s, "require \"we¦\"")),
        ["web", "web/pages", "web/route"]
    );
    assert_eq!(
        labels(&complete(&mut s, "require \"web/r¦\"")),
        ["web/route"]
    );
    assert_eq!(
        labels(&complete(&mut s, "require \"str¦\"")),
        ["string/builder"]
    );
    assert_eq!(complete(&mut s, "require \"buil¦\""), json!([]));
    for (name, uri) in [
        ("web", web),
        ("web/route", route),
        ("web/pages", pages),
        ("string/builder", builder),
    ] {
        resolves(&mut s, name, uri);
    }
}

#[test]
fn parent_segments_globs_and_nested_modules_use_the_existing_resolver() {
    let mut s = Server::default();
    let model = "file:///app/models/models.cr";
    let person = "file:///app/models/user.cr";
    let nested = "file:///app/models/admin/user.cr";
    for key in [model, person, nested] {
        add(&mut s, key);
    }
    let list = complete(&mut s, "require \"../mod¦\"");
    assert_eq!(
        labels(&list),
        ["../models", "../models/admin/user", "../models/user"]
    );
    assert_eq!(
        labels(&complete(&mut s, "require \"../models/u¦\"")),
        ["../models/user"]
    );
    assert_eq!(
        labels(&complete(&mut s, "require \"../models/user.c¦\"")),
        ["../models/user.cr"]
    );
    for (path, file) in [
        ("../models", model),
        ("../models/user", person),
        ("../models/admin/user", nested),
    ] {
        resolves(&mut s, path, file);
    }
    let items = query(&mut s, MAIN, "require \"../models/¦**\"", "definition");
    let paths: Vec<_> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["uri"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [model, person, nested]);
    add(&mut s, "file:///app/models.cr");
    resolves(&mut s, "../models", "file:///app/models.cr");
    assert!(labels(&complete(&mut s, "require \"../mod¦\"")).contains(&"../models/models"));
}

#[test]
fn paths_use_literal_crystal_text_and_utf16_ranges_even_for_escaped_hosts() {
    for base in [
        "file:///work%20area",
        "file:///c%3A/work",
        "vscode-remote://ssh-remote%2Bdev/work",
        "memfs:/work",
    ] {
        let main = format!("{base}/main.cr");
        for (literal, encoded) in [
            ("user name", "user%20name"),
            ("user+id", "user%2Bid"),
            ("user@host", "user@host"),
            ("user#1?", "user%231%3F"),
            ("user%2B", "user%252B"),
            ("user💎", "user%F0%9F%92%8E"),
            ("user list/猫", "user%20list/%E7%8C%AB"),
        ] {
            let mut s = Server::default();
            let dest = format!("{base}/{encoded}.cr");
            add(&mut s, &dest);
            add(&mut s, "memfs://elsewhere/work/user.cr");
            let entries = query(
                &mut s,
                &main,
                "# header\r\n\"🚀\"; require \"./u¦💎\"",
                "completion",
            );
            assert_eq!(
                labels(&entries),
                [format!("./{literal}")],
                "{main} {literal}"
            );
            let item = &entries[0];
            assert_eq!(item["textEdit"]["newText"], item["label"]);
            assert_eq!(
                item["textEdit"]["range"],
                json!({"start":{"line":1,"character":15},"end":{"line":1,"character":20}})
            );
            let targets = query(
                &mut s,
                &main,
                &format!("require \"./¦{literal}\""),
                "definition",
            );
            assert_eq!(targets[0]["uri"], dest);
        }
    }
}

#[test]
fn shard_layout_collisions_follow_crystal_search_order_and_update_on_delete() {
    let mut s = Server::default();
    let direct = "file:///app/lib/pkg/mod.cr";
    let bare = "file:///app/lib/pkg/src/mod.cr";
    let namespaced = "file:///app/lib/pkg/src/pkg/mod.cr";
    let nested = "file:///app/lib/pkg/mod/mod.cr";
    let shard_nested = "file:///app/lib/pkg/src/mod/mod.cr";
    let namespace_nested = "file:///app/lib/pkg/src/pkg/mod/mod.cr";
    let files = [
        direct,
        bare,
        namespaced,
        nested,
        shard_nested,
        namespace_nested,
    ];
    for key in files {
        add(&mut s, key);
    }
    for key in files {
        resolves(&mut s, "pkg/mod", key);
        let items = complete(&mut s, "require \"pkg/mo¦\"");
        assert_eq!(
            labels(&items)
                .iter()
                .filter(|&&name| name == "pkg/mod")
                .count(),
            1
        );
        s.request(json!({"method":"microlite/file","params":{"uri":key,"text":null}}));
    }
    assert_eq!(complete(&mut s, "require \"pkg/mo¦\""), json!([]));
}

#[test]
fn bare_shard_paths_connect_the_import_graph_without_leaking_another_project() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"},{"uri":"file:///other"}]}}));
    let path = "file:///app/lib/accounts/src/accounts.cr";
    add(&mut s, "file:///other/lib/accounts/src/accounts.cr");
    assert_eq!(complete(&mut s, "require \"acc¦\""), json!([]));
    add(&mut s, path);
    let answer = query(
        &mut s,
        MAIN,
        "require \"accounts\"\nUse¦r.new",
        "definition",
    );
    assert_eq!(answer.as_array().unwrap().len(), 1);
    assert_eq!(answer[0]["uri"], path);
    resolves(&mut s, "accounts", path);
}

#[test]
fn ordinary_strings_dynamic_paths_and_invalid_prefixes_offer_no_imports() {
    let mut s = Server::default();
    add(&mut s, "file:///app/src/user.cr");
    for source in [
        "# require \"./¦\"",
        "puts \"./¦\"",
        "obj.require \"./¦\"",
        "require \"./¦#{folder}\"",
        "require \"../../../¦\"",
        "require \"./unknown/¦\"",
        "require \"./user\"¦",
        "require \"./¦\\\\user\"",
    ] {
        assert_eq!(complete(&mut s, source), json!([]), "{source}");
    }
}

#[test]
fn unsaved_siblings_can_be_required_until_closed() {
    let mut s = Server::default();
    let draft = "file:///app/src/draft.cr";
    open(&mut s, draft, "class Draft; end");
    assert_eq!(labels(&complete(&mut s, "require \"./d¦\"")), ["./draft"]);
    resolves(&mut s, "./draft", draft);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":draft}}}));
    assert_eq!(complete(&mut s, "require \"./d¦\""), json!([]));
}

fn sdk(s: &mut Server, name: &str, source: &str) {
    let root = "file:///SDK%20root/src";
    let name = name.replace('λ', "%CE%BB");
    s.request(json!({"method":"microlite/stdlib","params":{
        "rootUri":root, "uri":format!("{root}/{name}.cr"),"text":source
    }}));
}

#[test]
fn a_nonrecursive_glob_stops_at_the_first_indexed_directory_even_without_direct_files() {
    let mut s = Server::default();
    let sdk_file = "file:///SDK%20root/src/json/pull_parser.cr";
    sdk(&mut s, "json/pull_parser", "class PullParser; end");
    resolves(&mut s, "json/*", sdk_file);

    let nested = "file:///app/lib/json/src/json.cr";
    add(&mut s, nested);
    assert_eq!(
        query(&mut s, MAIN, "require \"json/¦*\"", "definition"),
        json!([])
    );
    assert_eq!(
        query(
            &mut s,
            MAIN,
            "require \"json/*\"\nPull¦Parser",
            "definition"
        ),
        json!([])
    );
    resolves(&mut s, "json/**", nested);
    resolves(&mut s, "json/pull_parser", sdk_file);

    let direct = "file:///app/lib/json/local.cr";
    open(&mut s, direct, "class Local; end");
    resolves(&mut s, "json/*", direct);
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":direct}}}));
    s.request(json!({"method":"microlite/file","params":{"uri":nested,"text":null}}));
    resolves(&mut s, "json/*", sdk_file);
}

#[test]
fn nested_sdk_files_are_available_before_the_prelude_and_respect_shard_precedence() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}}));
    sdk(&mut s, "alpha/deep/client", "class Client; end");
    sdk(&mut s, "alpha/λ+1", "class Special; end");
    sdk(&mut s, "alpha", "require \"./alpha/**\"");
    assert_eq!(
        labels(&complete(&mut s, "require \"al¦\"")),
        ["alpha", "alpha/deep/client", "alpha/λ+1"]
    );
    resolves(
        &mut s,
        "alpha/deep/client",
        "file:///SDK%20root/src/alpha/deep/client.cr",
    );
    resolves(
        &mut s,
        "alpha/λ+1",
        "file:///SDK%20root/src/alpha/%CE%BB+1.cr",
    );
    let shard = "file:///app/lib/alpha/src/alpha.cr";
    add(&mut s, shard);
    resolves(&mut s, "alpha", shard);
    assert!(
        query(&mut s, MAIN, "require \"alpha\"\nCli¦ent", "definition")
            .as_array()
            .unwrap()
            .is_empty()
    );
    s.request(json!({"method":"microlite/file","params":{"uri":shard,"text":null}}));
    let defs = query(&mut s, MAIN, "require \"alpha\"\nCli¦ent", "definition");
    assert_eq!(
        defs[0]["uri"],
        "file:///SDK%20root/src/alpha/deep/client.cr"
    );
}

#[test]
fn prelude_imports_follow_the_requesting_workspace_flags_and_live_edits() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[
        {"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr","flags":["linux"]}]}},
        {"uri":"file:///other","microlite":{"entrypoints":[{"path":"main.cr","flags":["windows"]}]}}
    ]}}));
    sdk(&mut s, "prelude", "require \"core\"\nrequire \"base/*\"");
    sdk(&mut s, "base/shared", "require \"core\"\nclass Common; end");
    sdk(
        &mut s,
        "core",
        r#"{% if flag?(:unix) %}
  require "./unix"
{% else %}
  require "./portable"
{% end %}
require "./prelude""#,
    );
    for name in ["unix", "portable", "unrelated"] {
        sdk(&mut s, name, "class Platform; end");
    }
    let other = "file:///other/main.cr";
    for (uri, name) in [(MAIN, "unix"), (other, "portable")] {
        let result = query(&mut s, uri, "Plat¦form", "definition");
        assert_eq!(result.as_array().unwrap().len(), 1, "{result}");
        assert_eq!(
            result[0]["uri"],
            format!("file:///SDK%20root/src/{name}.cr")
        );
        let result = query(
            &mut s,
            uri,
            "require \"base/shared\"\nCo¦mmon",
            "definition",
        );
        assert_eq!(result.as_array().unwrap().len(), 1, "{result}");
    }
    let prelude = "file:///SDK%20root/src/prelude.cr";
    open(&mut s, prelude, "require \"unrelated\"");
    assert_eq!(
        query(&mut s, MAIN, "Plat¦form", "definition")[0]["uri"],
        "file:///SDK%20root/src/unrelated.cr"
    );
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":prelude}}}));
    assert_eq!(
        query(&mut s, MAIN, "Plat¦form", "definition")[0]["uri"],
        "file:///SDK%20root/src/unix.cr"
    );
}

#[test]
fn c_imports_use_one_target_per_project_including_in_the_prelude() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{
        "microliteHost":{"platform":"darwin","arch":"arm64"},
        "workspaceFolders":[
            {"uri":"file:///app","microlite":{"entrypoints":[{"path":"main.cr","flags":["linux","x86_64","musl"]}]}},
            {"uri":"file:///windows","microlite":{"entrypoints":[{"path":"main.cr","flags":["win32"]}]}},
            {"uri":"file:///mac"}
        ]
    }}));
    sdk(&mut s, "prelude", "require \"c/string\"");
    sdk(&mut s, "lib_c/linux/tls", "class TLS; end");
    for target in [
        "aarch64-darwin",
        "x86_64-linux-gnu",
        "x86_64-linux-musl",
        "x86_64-windows-msvc",
    ] {
        sdk(
            &mut s,
            &format!("lib_c/{target}/c/string"),
            "class Platform; end",
        );
    }
    for (uri, target) in [
        (MAIN, "x86_64-linux-musl"),
        ("file:///windows/main.cr", "x86_64-windows-msvc"),
        ("file:///mac/main.cr", "aarch64-darwin"),
    ] {
        let key = format!("file:///SDK%20root/src/lib_c/{target}/c/string.cr");
        for source in ["Plat¦form", "require \"c/st¦ring\""] {
            let defs = query(&mut s, uri, source, "definition");
            assert_eq!(defs.as_array().unwrap().len(), 1, "{defs}");
            assert_eq!(defs[0]["uri"], key);
        }
        assert_eq!(
            labels(&query(&mut s, uri, "require \"c/st¦\"", "completion")),
            ["c/string"]
        );
    }
    assert_eq!(
        labels(&complete(&mut s, "require \"c/lin¦\"")),
        ["c/linux/tls"]
    );
    resolves(
        &mut s,
        "c/linux/tls",
        "file:///SDK%20root/src/lib_c/linux/tls.cr",
    );
    assert_eq!(
        query(
            &mut s,
            "file:///mac/main.cr",
            "require \"c/lin¦\"",
            "completion"
        ),
        json!([])
    );
    let local = "file:///app/lib/c/string.cr";
    add(&mut s, local);
    resolves(&mut s, "c/string", local);
}

#[test]
fn workspace_prelude_members_keep_the_active_programs_order_across_file_switches() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[
        {"uri":"file:///app","microlite":{"entrypoints":[
            {"path":"src/main.cr","flags":["preview"]}, {"path":"src/other.cr"}
        ]}}, {"uri":"file:///second"}
    ]}}));
    let sdk = "file:///app/src";
    let uri = |name: &str| format!("{sdk}/{name}.cr");
    let body = "class Marker; end\nMarker.new";
    for (name, source) in [
        ("main", "require \"./explicit\""),
        ("other", "require \"./explicit\""),
        ("explicit", ""),
        (
            "prelude",
            "require \"./base\"\n{% if flag?(:preview) %}\nrequire \"./preview\"\n{% end %}",
        ),
        ("base", "require \"./shared\""),
        ("shared", ""),
        ("preview", ""),
        ("optional", ""),
    ] {
        let text = format!("{body}\n{source}");
        s.request(
            json!({"method":"microlite/stdlib","params":{"uri":uri(name),"rootUri":sdk,"text":text}}),
        );
        s.request(json!({"method":"microlite/file","params":{"uri":uri(name),"text":text}}));
    }
    let locations = |s: &mut Server, path: &str| {
        let result = query(s, path, "class Marker; end\nMa¦rker.new\n", "definition");
        s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":path}}}));
        result
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["uri"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let active = ["main", "explicit", "prelude", "base", "shared", "preview"].map(uri);
    for leaf in ["explicit", "shared", "preview", "explicit"] {
        assert_eq!(locations(&mut s, &uri(leaf)), active, "{leaf}");
    }
    // Another project consumes this SDK with its own flags and entrypoint.
    let second = "file:///second/main.cr";
    assert_eq!(
        locations(&mut s, second),
        [
            second.to_owned(),
            uri("prelude"),
            uri("base"),
            uri("shared")
        ]
    );
    assert_eq!(locations(&mut s, &uri("shared")), active);
    assert_eq!(
        locations(&mut s, &uri("optional")),
        ["optional", "prelude", "base", "shared", "preview"].map(uri)
    );
    s.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app","name":"src/other.cr"}}));
    assert_eq!(
        locations(&mut s, &uri("shared")),
        ["other", "explicit", "prelude", "base", "shared"].map(uri)
    );
    assert_eq!(
        locations(&mut s, &uri("preview")),
        ["preview", "prelude", "base", "shared"].map(uri)
    );
}

fn links(s: &mut Server, uri: &str) -> Value {
    let mut r=s.request(json!({"id":2,"method":"textDocument/documentLink","params":{"textDocument":{"uri":uri}}})).unwrap();
    assert!(r.get("error").is_none(), "{r}");
    r["result"].take()
}

#[test]
fn document_links_follow_actual_load_paths_quote_bounds_and_unsaved_overlays() {
    let mut s = Server::default();
    let r=s.request(json!({"id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app"}]}})).unwrap();
    assert!(r["result"]["capabilities"]["documentLinkProvider"].is_object());
    let web = "file:///app/lib/web/src/web.cr";
    let local = "file:///app/src/a%20b.cr";
    let sdk = "file:///sdk/string.cr";
    add(&mut s, web);
    open(&mut s, local, "class Draft; end");
    s.request(json!({"method":"microlite/stdlib","params":{"uri":sdk,"text":"class String; end"}}));
    open(
        &mut s,
        MAIN,
        "\"🌗\"; require \"./a b\" # comment\r\nrequire \"web\"\r\nrequire \"string.cr\"\r\nrequire \"bad\"",
    );
    let link = |line: usize, a: usize, b: usize, uri: &str| json!({"range":{"start":{"line":line,"character":a},"end":{"line":line,"character":b}},"target":uri});
    assert_eq!(
        links(&mut s, MAIN),
        json!([
            link(0, 15, 20, local),
            link(1, 9, 12, web),
            link(2, 9, 18, sdk)
        ])
    );
    s.request(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":local}}}));
    assert_eq!(links(&mut s, MAIN).as_array().unwrap().len(), 2);
    s.request(
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":MAIN,"version":2},
        "contentChanges":[{"text":"require \"./missing\""}]}}),
    );
    assert_eq!(links(&mut s, MAIN), json!([]));
    add(&mut s, "file:///app/src/missing.cr");
    assert_eq!(
        links(&mut s, MAIN),
        json!([link(0, 9, 18, "file:///app/src/missing.cr")])
    );
}

#[test]
fn link_only_resolved_literals_in_code_and_never_guess_a_glob_target() {
    let mut s = Server::default();
    add(&mut s, "file:///app/src/user.cr");
    add(&mut s, "file:///app/src/more.cr");
    let glob = query(&mut s, MAIN, "require \"¦./*\"", "definition");
    assert_eq!(glob.as_array().unwrap().len(), 2);
    assert!(
        glob.as_array()
            .unwrap()
            .iter()
            .all(|loc| loc["uri"] != MAIN)
    );
    for code in [
        "require \"./*\"",
        "require \"./main\"",
        "# require \"./user\"",
        "x = %(require \"./user\")",
        "require \"./user",
        "require \"./#{user}\"",
        "require \"./missing\"",
        "require \"\"",
    ] {
        open(&mut s, MAIN, code);
        assert_eq!(links(&mut s, MAIN), json!([]), "{code}");
    }
    let template = "file:///app/src/show.ecr";
    open(
        &mut s,
        template,
        "require \"./user\" <%# require \"./user\" %>\n<% require \"./user\" %>",
    );
    assert_eq!(
        links(&mut s, template),
        json!([{"range":{"start":{"line":1,"character":12},"end":{"line":1,"character":18}},"target":"file:///app/src/user.cr"}])
    );
}

#[test]
fn link_only_the_import_selected_by_the_current_target() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[
        {"name":"on","path":"src/main.cr","flags":["on"]},{"name":"off","path":"src/main.cr","flags":[]}
    ]}}]}}));
    for side in ["on", "off"] {
        add(&mut s, &format!("file:///app/src/{side}.cr"));
    }
    open(
        &mut s,
        MAIN,
        "{% if flag?(:on) %}\nrequire \"./on\"\n{% else %}\nrequire \"./off\"\n{% end %}",
    );
    for side in ["on", "off"] {
        s.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app","name":side}}));
        let hits = links(&mut s, MAIN);
        assert_eq!(hits.as_array().unwrap().len(), 1, "{hits}");
        assert_eq!(hits[0]["target"], format!("file:///app/src/{side}.cr"));
    }
}
