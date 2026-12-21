//! Exercise the public protocol with the same unsaved document across switches.
use microlite::Server;
use serde_json::{Value, json};

const ROOT: &str = "file:///app";
const DOC: &str = "file:///app/view.cr";

fn rpc(s: &mut Server, method: &str, params: Value) -> Value {
    let r = s
        .request(json!({"id":1,"method":method,"params":params}))
        .unwrap();
    assert!(r.get("error").is_none(), "{method}: {r}");
    r["result"].clone()
}

fn start(settings: Value) -> Server {
    let mut s = Server::default();
    rpc(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":ROOT,"microlite":settings}]}),
    );
    s
}

fn select(s: &mut Server, name: &str) {
    assert_eq!(
        rpc(
            s,
            "microlite/selectEntrypoint",
            json!({"rootUri":"file:///app/", "name":name})
        ),
        true
    );
}

fn file(s: &mut Server, name: &str, text: &str) {
    s.index_source(&format!("{ROOT}/{name}.cr"), Some(text), None);
}

fn open(s: &mut Server, source: &str) {
    rpc(
        s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":DOC, "version":1, "text":source}}),
    );
}

fn at(s: &mut Server, method: &str, line: usize, character: usize) -> Value {
    rpc(
        s,
        &format!("textDocument/{method}"),
        json!({"textDocument":{"uri":DOC},"position":{"line":line,"character":character}}),
    )
}

#[test]
fn same_path_can_switch_versions_and_flags_without_losing_the_dirty_buffer() {
    let mut s = start(json!({"activeEntrypoint":"stable","entrypoints":[
        {"name":"next","path":"cli.cr","crystalVersion":"1.23.0-dev","flags":["preview"]},
        {"name":"stable","path":"cli.cr","crystalVersion":"1.22.3"},
        {"name":"plain","path":"cli.cr","crystalVersion":"1.23.0-dev"},
        {"path":"schema.cr","crystalVersion":"1.22.3"}
    ]}));
    file(
        &mut s,
        "cli",
        r#"{% if compare_versions(Crystal::VERSION, "1.23.0-dev") >= 0 && flag?(:preview) %}
  require "./next"
{% else %}
  require "./stable"
{% end %}
require "./view""#,
    );
    file(&mut s, "schema", "require \"./view\"\nclass Policy; end");
    for path in ["stable", "next"] {
        file(&mut s, path, "class Policy; end");
    }
    file(&mut s, "view", "# disk");
    open(
        &mut s,
        r#"Policy.new
class Rule
  {% unless compare_versions(::Crystal::VERSION, "1.23.0-dev") >= 0 %}
    def external_name? : Bool; true; end
  {% end %}
  {% if flag?(:preview) %}
    def preview : Bool; true; end
  {% end %}
end
rule = Rule.new
rule.external_name?
rule.preview
value = {% if compare_versions(Crystal::VERSION, "1.23.0-dev") < 0 %} false {% else %} 42 {% end %}
value
"#,
    );
    for (name, file, legacy, preview) in [
        (None, "stable", true, false),
        (Some("next"), "next", false, true),
        (Some("plain"), "stable", false, false),
        (Some("schema.cr"), "schema", true, false),
        (Some("stable"), "stable", true, false),
    ] {
        if let Some(name) = name {
            select(&mut s, name);
        }
        let hit = at(&mut s, "definition", 0, 2);
        assert_eq!(hit.as_array().unwrap().len(), 1, "{name:?} {hit}");
        assert_eq!(hit[0]["uri"], format!("{ROOT}/{file}.cr"));
        for (line, visible) in [(10, legacy), (11, preview)] {
            let hit = at(&mut s, "definition", line, 8);
            assert_eq!(
                hit.as_array().unwrap().len(),
                usize::from(visible),
                "{name:?} {line} {hit}"
            );
        }
        let hover = at(&mut s, "hover", 13, 2);
        assert_eq!(
            hover["contents"]["value"],
            if legacy {
                "value : Bool"
            } else {
                "value : Int32"
            },
            "{name:?} {hover}"
        );
        let items = at(&mut s, "completion", 10, 5);
        for (label, visible) in [("external_name?", legacy), ("preview", preview)] {
            assert_eq!(
                items
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["label"] == label),
                visible,
                "{label} {name:?} {items}"
            );
        }
    }
}

#[test]
fn version_precedence_controls_sdk_imports_and_reflected_constants_together() {
    let mut s = start(json!({"entrypoints":[
        {"path":"view.cr","name":"rc","crystalVersion":"1.10.0-rc.10"},
        {"path":"view.cr","name":"release","crystalVersion":"1.10.0+vendor.7"},
        {"path":"view.cr","name":"old","crystalVersion":"1.9.9"},
        {"path":"view.cr","name":"default"}
    ]}));
    for (name, text) in [
        (
            "prelude",
            r#"module Crystal; end
{% if compare_versions(::Crystal::VERSION, "1.10.0") == 0 %}
  require "./release"
{% elsif compare_versions(Crystal::VERSION, "1.10.0-rc.2") >= 0 %}
  require "./recent"
{% else %}
  require "./old"
{% end %}
module SDK
  {% if compare_versions(::Crystal.constant("VERSION"), "1.10.0") >= 0 %}
    def self.latest; end
  {% end %}
end"#,
        ),
        ("release", "class Feature; end"),
        ("recent", "class Feature; end"),
        ("old", "class Feature; end"),
    ] {
        s.index_stdlib(
            &format!("file:///sdk/{name}.cr"),
            Some(text),
            Some("file:///sdk"),
        );
    }
    open(&mut s, "Feature.new\nSDK.latest");
    for (name, path, new) in [
        ("rc", "recent", false),
        ("release", "release", true),
        ("old", "old", false),
        ("default", "recent", true),
        ("rc", "recent", false),
    ] {
        select(&mut s, name);
        let hit = at(&mut s, "definition", 0, 2);
        assert_eq!(
            hit[0]["uri"],
            format!("file:///sdk/{path}.cr"),
            "{name} {hit}"
        );
        let decl = at(&mut s, "definition", 1, 6);
        assert_eq!(
            decl.as_array().unwrap().len(),
            usize::from(new),
            "{name} {decl}"
        );
    }
}

#[test]
fn invalid_or_removed_settings_never_choose_a_different_build() {
    for bad in [
        json!({"entrypoint":"main.cr"}),
        json!({"flags":["preview"]}),
        json!({"crystalVersion":"1.22.3"}),
        json!({"entrypoints":[]}),
        json!({"entrypoints":[{"path":"../main.cr"}]}),
        json!({"entrypoints":[{"path":"main.cr","flags":[0]}]}),
        json!({"entrypoints":[{"path":"main.cr","crystalVersion":"latest"}]}),
        json!({"entrypoints":[{"path":"main.cr","crystalVersion":"2147483648.0.0"}]}),
        json!({"entrypoints":[{"path":"main.cr"},{"path":"main.cr"}]}),
        json!({"entrypoints":[{"path":"main.cr"}],"activeEntrypoint":"missing"}),
    ] {
        let mut s = start(bad.clone());
        assert!(s.reflection_inputs(ROOT).is_none(), "{bad}");
        file(&mut s, "main", "require \"./view\"\nclass Hidden; end");
        open(&mut s, "Hidden.new\nclass Local; end\nLocal.new");
        assert_eq!(at(&mut s, "definition", 0, 1), json!([]), "{bad}");
        assert_eq!(at(&mut s, "definition", 2, 1)[0]["uri"], DOC);
    }
}

#[test]
fn failed_selection_preserves_the_active_program_and_switching_rejects_old_tickets() {
    let mut s = start(json!({"entrypoints":[
        {"path":"first.cr","flags":["preview"]},
        {"path":"second.cr","crystalVersion":"1.23.0-dev"}
    ]}));
    let ticket = s.begin_expansions(ROOT).unwrap();
    for (root, name) in [(ROOT, "missing"), ("file:///other", "second.cr")] {
        let err = s.request(json!({"id":2,"method":"microlite/selectEntrypoint","params":{"rootUri":root,"name":name}})).unwrap();
        assert_eq!(err["error"]["code"], -32602);
        let (path, flags) = s.reflection_inputs(ROOT).unwrap();
        assert_eq!(path, Some("first.cr"));
        assert_eq!(flags, ["preview"]);
    }
    select(&mut s, "second.cr");
    assert!(s.reflection_inputs(ROOT).is_none());
    assert!(s.begin_expansions(ROOT).is_none());
    assert_eq!(s.install_expansions(ROOT, ticket, &[]), Some(false));
    select(&mut s, "first.cr");
    assert_eq!(s.reflection_inputs(ROOT).unwrap().0, Some("first.cr"));
}

#[test]
fn selected_code_keeps_lexical_bindings_and_reference_positions_across_switches() {
    let mut s = start(json!({"entrypoints":[
        {"path":"main.cr","name":"legacy","crystalVersion":"1.22.3"},
        {"path":"main.cr","name":"next","crystalVersion":"1.23.0-dev","flags":["new_api"]}
    ]}));
    file(&mut s, "main", "require \"./view\"\nrequire \"./caller\"");
    file(
        &mut s,
        "caller",
        r#"{% if flag?(:new_api) %}
  Api.new.fetch
{% else %}
  Api.new.fetch
{% end %}"#,
    );
    let source = r#"class Api
  def fetch : Bool; true; end
end
def read(api : Api)
  {% if compare_versions(Crystal::VERSION, "1.23.0-dev") >= 0 %}
    {% if flag?(:new_api) %}
      api.fetch
    {% end %}
  {% else %}
    "💎"; api.fetch
  {% end %}
end"#
        .replace('\n', "\r\n");
    open(&mut s, &source);
    for (name, active, col, inactive, other) in [
        ("legacy", 9, 14, 6, 3),
        ("next", 6, 10, 9, 1),
        ("legacy", 9, 14, 6, 3),
    ] {
        select(&mut s, name);
        let hit = at(&mut s, "definition", active, col + 1);
        assert_eq!(
            hit[0]["range"]["start"],
            json!({"line":1,"character":6}),
            "{name} {hit}"
        );
        assert_eq!(
            at(&mut s, "hover", active, col + 1)["contents"]["value"],
            "def fetch : Bool"
        );
        assert_eq!(
            at(
                &mut s,
                "definition",
                inactive,
                if inactive == 9 { 15 } else { 11 }
            ),
            json!([])
        );
        let refs = rpc(
            &mut s,
            "textDocument/references",
            json!({"textDocument":{"uri":DOC},"position":{"line":active,"character":col+1},"context":{"includeDeclaration":false}}),
        );
        assert_eq!(refs.as_array().unwrap().len(), 2, "{name} {refs}");
        assert_eq!(
            refs[0]["range"]["start"],
            json!({"line":other,"character":10})
        );
        assert_eq!(
            refs[1]["range"]["start"],
            json!({"line":active,"character":col})
        );
    }
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":DOC,"version":2},
        "contentChanges":[{"text":source.replace("1.23.0-dev","1.21.0")}]}),
    );
    assert_eq!(at(&mut s, "definition", 9, 15), json!([]));
}

#[test]
fn bad_versions_and_dynamic_guards_do_not_choose_a_fallback_arm() {
    for expr in [
        r#"compare_versions(Crystal::VERSION, "1.2")"#,
        r#"compare_versions(config(), "1.0.0")"#,
    ] {
        let mut s = start(json!({"entrypoints":[{"path":"view.cr","crystalVersion":"1.22.3"}]}));
        file(&mut s, "bad", "class Api; end");
        open(
            &mut s,
            &format!(
                r#"{{% if {expr} < 0 %}}
  require "./bad"
{{% else %}}
  require "./bad"
{{% end %}}
Api.new"#
            ),
        );
        assert_eq!(at(&mut s, "definition", 5, 1), json!([]), "{expr}");
    }
}

#[test]
fn parameters_are_stable_across_entrypoint_and_unsaved_caller_edits() {
    let mut s = start(json!({"entrypoints":[
        {"name":"one","path":"one.cr"}, {"name":"two","path":"two.cr"}
    ]}));
    let caller = |value: &str| {
        format!(
            "require \"./view\"\nclass Driver\n def send\n View.new.display({value})\n end\nend"
        )
    };
    file(&mut s, "one", &caller("1"));
    file(&mut s, "two", &caller("false"));
    let view = "class View\n def display(value)\n  value\n end\nend";
    file(&mut s, "view", view);
    open(&mut s, view);
    let hover = |s: &mut Server| at(s, "hover", 2, 4)["contents"]["value"].clone();
    assert_eq!(hover(&mut s), "value : _");
    select(&mut s, "two");
    assert_eq!(hover(&mut s), "value : _");
    let uri = "file:///app/two.cr";
    rpc(
        &mut s,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"version":1,"text":caller("false")}}),
    );
    rpc(
        &mut s,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":caller("\"changed\"")}]}),
    );
    assert_eq!(hover(&mut s), "value : _");
    select(&mut s, "one");
    assert_eq!(hover(&mut s), "value : _");
    select(&mut s, "two");
    assert_eq!(hover(&mut s), "value : _");
    rpc(
        &mut s,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri}}),
    );
    assert_eq!(hover(&mut s), "value : _");
}

#[test]
fn workspace_snapshot_respects_new_compiler_flags_and_imports() {
    fn run(cache: &[u8], preview: bool) -> Option<Vec<u8>> {
        let flags = if preview { vec!["preview"] } else { vec![] };
        let mut s = start(json!({"entrypoints":[{"path":"view.cr","flags":flags}]}));
        s.load_project_cache(cache);
        file(&mut s, "legacy", "def edition; 1; end");
        file(&mut s, "next", "def edition; 2; end");
        file(
            &mut s,
            "select",
            "{% if flag?(:preview) %}\nrequire \"./next\"\n{% else %}\nrequire \"./legacy\"\n{% end %}",
        );
        file(
            &mut s,
            "model",
            "class Model\n{% if flag?(:preview) %}\ndef preview; end\n{% end %}\nend",
        );
        let bytes = s.finish_project_cache();
        open(
            &mut s,
            "require \"./select\"\nrequire \"./model\"\nedition\n",
        );
        let name = if preview { "next" } else { "legacy" };
        assert_eq!(
            at(&mut s, "definition", 2, 2)[0]["uri"],
            format!("{ROOT}/{name}.cr")
        );
        bytes
    }
    let old = run(&[], false).unwrap();
    assert!(run(&old, false).is_none());
    let updated = run(&old, true).unwrap();
    assert!(run(&updated, true).is_none());
}

#[test]
fn macro_snapshots_require_the_same_sources_target_and_saved_buffers() {
    let run = |snapshot: &[u8], preview: bool, sdk: &str, disk: &str, buffer: &str| {
        let flags = if preview { vec!["preview"] } else { vec![] };
        let mut s = start(json!({"entrypoints":[{"path":"view.cr","flags":flags}]}));
        s.load_sdk_cache(&[]);
        s.load_project_cache(&[]);
        s.load_graph_cache(snapshot);
        s.index_stdlib("file:///sdk/prelude.cr", Some(sdk), Some("file:///sdk"));
        file(&mut s, "view", disk);
        open(&mut s, buffer);
        let hit = at(&mut s, "definition", 1, 6);
        let local = at(&mut s, "definition", 2, 6);
        (hit, local, s.take_graph_cache())
    };
    let sdk = "class Box\n{% unless flag?(:preview) %}def self.ready; end{% end %}\nend";
    let source = "class App; {% if true %}def self.local; end{% end %}; end\nBox.ready\nApp.local";
    let (hit, local, cache) = run(&[], false, sdk, source, source);
    assert_eq!(hit[0]["uri"], "file:///sdk/prelude.cr");
    assert_eq!(local[0]["uri"], DOC);
    let cache = cache.unwrap();
    let (warm, restored, saved) = run(&cache, false, sdk, source, source);
    assert_eq!((warm, restored), (hit.clone(), local));
    assert!(saved.is_none());
    assert_eq!(run(&cache, true, sdk, source, source).0, json!([]));
    assert_eq!(
        run(&cache, false, "class Box; end", source, source).0,
        json!([])
    );
    let changed = source.replace("self.local", "self.changed");
    assert_eq!(run(&cache, false, sdk, &changed, &changed).1, json!([]));
    let dirty = run(&cache, false, sdk, source, &changed);
    assert_eq!(dirty.1, json!([]));
    assert!(
        !dirty
            .2
            .unwrap_or_default()
            .windows(7)
            .any(|w| w == b"changed")
    );
    let repaired = run(&cache[..cache.len() / 2], false, sdk, source, source);
    assert_eq!(repaired.0, hit);
    assert!(repaired.2.is_some());
}

#[test]
fn macro_snapshots_exclude_host_file_requests() {
    let mut s = start(json!({"entrypoints":[{"path":"view.cr"}]}));
    s.load_project_cache(&[]);
    s.load_graph_cache(&[]);
    let text = "class Box\n  {% begin %}def self.{{read_file(\"data.txt\").strip.id}}; end{% end %}\nend\nBox.first";
    file(&mut s, "view", text);
    open(&mut s, text);
    at(&mut s, "definition", 3, 5);
    assert!(!s.macro_requests().is_empty());
    assert!(s.take_graph_cache().is_none());
}

#[test]
fn library_discovery_follows_the_root_manifest_only_as_a_fallback() {
    let manifest = "file:///app/shard.yml";
    for (settings, default) in [
        (json!({}), true),
        (json!({"entrypoints":[{"path":"other.cr"}]}), false),
        (json!({"entrypoints":[]}), false),
    ] {
        let mut s = start(settings);
        // A second root reaches view without the model. Only a valid
        // library anchor moves db ahead of this lexical tie-breaker.
        file(&mut s, "src/aaa", "require \"../view\"");
        file(&mut s, "src/db", "require \"./model\"\nrequire \"../view\"");
        file(&mut s, "src/model", "class Model; end");
        open(&mut s, "Model.new");
        // Navigation includes secondary programs. Hover uses only the preferred one.
        let found = |s: &mut Server| !at(s, "hover", 0, 2).is_null();
        assert!(!found(&mut s));
        for text in [
            "name: ../src/db",
            "name: db\nname: other",
            "name: db\ntargets:\n  a:\n    main: a.cr\n  b:\n    main: b.cr",
            "name: [db]",
            "name: db\n: missing key",
            "name: absent",
        ] {
            s.index_source(manifest, Some(text), None);
            assert!(!found(&mut s), "{text}");
        }
        s.index_source(manifest, Some("name: 'db' # library\nversion: 1.0"), None);
        assert_eq!(found(&mut s), default);
        s.index_source(manifest, Some("name: renamed"), None);
        assert!(!found(&mut s));
        s.index_source(manifest, Some("name: db"), None);
        assert_eq!(found(&mut s), default);
        s.index_source(manifest, None, None);
        assert!(!found(&mut s));
    }
}

#[test]
fn navigation_snapshots_validate_each_root_and_exclude_unsaved_inputs() {
    let run = |snapshot: &[u8], second: &str, dirty: bool| {
        let mut s = start(json!({}));
        s.load_project_cache(&[]);
        s.load_graph_cache(snapshot);
        let source = "class Item; end\nItem.new.price";
        file(&mut s, "view", source);
        for (root, method) in [("api", "price"), ("worker", second)] {
            file(
                &mut s,
                root,
                &format!(
                    "require \"./view\"\nclass Item; {{% if true %}}def {method}; end{{% end %}}; end"
                ),
            );
        }
        open(
            &mut s,
            if dirty {
                "class Item; end\nItem.new.price # edit"
            } else {
                source
            },
        );
        if !snapshot.is_empty() {
            at(&mut s, "hover", 1, 10);
            assert!(
                s.take_graph_cache().is_none(),
                "hover must preserve unread programs"
            );
        }
        let result = at(&mut s, "definition", 1, 10);
        (result, s.take_graph_cache())
    };
    let (cold, bytes) = run(&[], "price", false);
    assert_eq!(cold.as_array().unwrap().len(), 2);
    let bytes = bytes.unwrap();
    assert_eq!(run(&bytes, "price", false), (cold.clone(), None));
    let changed = run(&bytes, "cost", false);
    assert_eq!(changed.0.as_array().unwrap().len(), 1);
    assert!(changed.1.is_some());
    assert_eq!(run(&[], "price", true), (cold, None));
}

#[test]
fn secondary_sdk_extensions_revalidate_their_own_sources() {
    fn run(bytes: &[u8], method: &str) -> (Value, Option<Vec<u8>>) {
        let mut s = start(json!({}));
        s.load_project_cache(&[]);
        s.load_sdk_cache(&[]);
        s.load_graph_cache(bytes);
        s.index_stdlib(
            "file:///sdk/prelude.cr",
            Some("class Item; end"),
            Some("file:///sdk"),
        );
        s.index_stdlib(
            "file:///sdk/optional.cr",
            Some(&format!(
                "class Item; {{% if true %}}def {method}; end{{% end %}}; end"
            )),
            Some("file:///sdk"),
        );
        file(&mut s, "api", "require \"./view\"");
        file(&mut s, "worker", "require \"optional\"\nrequire \"./view\"");
        file(&mut s, "view", "Item.new.price");
        open(&mut s, "Item.new.price");
        let result = at(&mut s, "definition", 0, 10);
        (result, s.take_graph_cache())
    }
    let (cold, bytes) = run(&[], "price");
    assert_eq!(cold[0]["uri"], "file:///sdk/optional.cr");
    let bytes = bytes.unwrap();
    assert_eq!(run(&bytes, "price"), (cold, None));
    assert_eq!(run(&bytes, "cost").0, json!([]));
}

#[test]
fn caller_search_can_populate_the_first_navigation_snapshot() {
    let load = |bytes: &[u8]| {
        let mut s = start(json!({}));
        s.load_project_cache(&[]);
        s.load_graph_cache(bytes);
        let view = "class Item; def price; 1; end; end\nItem.new.price";
        file(&mut s, "view", view);
        for root in ["api", "worker"] {
            file(&mut s, root, "require \"./view\"\nItem.new.price");
        }
        open(&mut s, view);
        s
    };
    let mut cold = load(&[]);
    let refs = rpc(
        &mut cold,
        "textDocument/references",
        json!({
            "textDocument":{"uri":DOC},"position":{"line":0,"character":17},
            "context":{"includeDeclaration":false}
        }),
    );
    assert_eq!(refs.as_array().unwrap().len(), 3);
    let mut warm = load(&cold.take_graph_cache().unwrap());
    assert_eq!(at(&mut warm, "definition", 1, 10)[0]["uri"], DOC);
    assert!(warm.take_graph_cache().is_none());
}

#[test]
fn shared_callers_are_reported_once_beyond_the_live_program_cache() {
    let mut s = start(json!({}));
    let source = "class Shared; end";
    file(&mut s, "view", source);
    for i in 0..32 {
        file(
            &mut s,
            &format!("calls/site{i}"),
            "require \"../view\"\nShared.new",
        );
    }
    for i in 0..8 {
        file(&mut s, &format!("root{i}"), "require \"./calls/*\"");
    }
    open(&mut s, source);
    let refs = rpc(
        &mut s,
        "textDocument/references",
        json!({
            "textDocument":{"uri":DOC},"position":{"line":0,"character":7},
            "context":{"includeDeclaration":false}
        }),
    );
    let refs = refs.as_array().unwrap();
    assert_eq!(refs.len(), 32);
    assert!(
        refs.windows(2)
            .all(|pair| pair[0]["uri"].as_str() < pair[1]["uri"].as_str())
    );
    let rename = rpc(
        &mut s,
        "textDocument/rename",
        json!({
            "textDocument":{"uri":DOC},"position":{"line":0,"character":7},"newName":"Renamed"
        }),
    );
    assert_eq!(rename["documentChanges"].as_array().unwrap().len(), 33);
}

#[test]
fn later_references_extend_the_navigation_snapshot() {
    fn load(bytes: &[u8]) -> Server {
        let mut s = start(json!({}));
        s.load_project_cache(&[]);
        s.load_graph_cache(bytes);
        let view = "class Item; def price; 1; end; end\nItem.new.price";
        file(&mut s, "view", view);
        for root in ["api", "worker"] {
            file(&mut s, root, "require \"./view\"\nItem.new.price");
        }
        file(
            &mut s,
            "spec/item_spec",
            "require \"../view\"\nItem.new.price",
        );
        open(&mut s, view);
        s
    }
    let references = |s: &mut Server| {
        rpc(
            s,
            "textDocument/references",
            json!({
                "textDocument":{"uri":DOC},"position":{"line":0,"character":17},
                "context":{"includeDeclaration":false}
            }),
        )
    };
    let mut cold = load(&[]);
    at(&mut cold, "hover", 1, 10);
    let primary = cold.take_graph_cache().unwrap();
    assert_eq!(at(&mut cold, "definition", 1, 10)[0]["uri"], DOC);
    let production = cold.take_graph_cache().expect("save production programs");
    assert!(production.len() > primary.len());
    assert!(cold.take_graph_cache().is_none());
    let refs = references(&mut cold);
    assert_eq!(refs.as_array().unwrap().len(), 4);
    let full = cold.take_graph_cache().expect("save spec consumers");
    assert!(full.len() > production.len());

    // A partial snapshot can also grow on the next launch.
    let mut partial = load(&production);
    at(&mut partial, "definition", 1, 10);
    assert!(partial.take_graph_cache().is_none());
    assert_eq!(references(&mut partial), refs);
    assert!(partial.take_graph_cache().is_some());

    // A saved file change stops publication, even for a still-valid root.
    let mut changed = load(&production);
    at(&mut changed, "definition", 1, 10);
    file(
        &mut changed,
        "spec/item_spec",
        "require \"../view\"\nItem.new.price\nItem.new.price",
    );
    assert_eq!(references(&mut changed).as_array().unwrap().len(), 5);
    assert!(changed.take_graph_cache().is_none());

    let mut warm = load(&full);
    at(&mut warm, "definition", 1, 10);
    assert!(warm.take_graph_cache().is_none());
    assert_eq!(references(&mut warm), refs);
    assert!(warm.take_graph_cache().is_none(), "all consumers restored");
}
