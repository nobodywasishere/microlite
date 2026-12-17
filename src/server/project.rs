use super::Server;
use crate::{macros::CompilerTarget, target::Target};
use serde_json::json;

fn flag(target: &Target, key: &str) -> Option<bool> {
    target.flag_value(key, false).map(|value| value.truthy())
}

#[test]
fn builtins_follow_the_selected_program_without_changing_compiler_flags() {
    let mut s = Server::default();
    s.request(json!({"method":"initialize","params":{
        "microliteHost":{"platform":"darwin","arch":"arm64"},
        "workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[
            {"path":"main.cr","flags":["custom"]},
            {"path":"cross.cr","flags":["linux","i386","musl"]},
            {"path":"win.cr","flags":["win32","x86_64"]},
            {"path":"web.cr","flags":["wasi"]}
        ]}}]
    }}));
    let uri = "file:///app/main.cr";
    let check = |target: &Target, yes: &[&str], no: &[&str]| {
        for &key in yes {
            assert_eq!(flag(target, key), Some(true), "{key}");
        }
        for &key in no {
            assert_eq!(flag(target, key), Some(false), "{key}");
        }
    };
    check(
        s.target(uri),
        &["darwin", "unix", "aarch64", "bits64", "custom"],
        &["win32", "gnu", "x86_64"],
    );
    check(
        s.target("file:///other.cr"),
        &["unix", "darwin", "aarch64"],
        &["custom"],
    );
    assert_eq!(s.reflection_inputs("file:///app").unwrap().1, ["custom"]);
    for (path, yes, no) in [
        (
            "cross.cr",
            &["linux", "unix", "musl", "i386", "bits32"][..],
            &["gnu", "darwin", "bits64", "aarch64"][..],
        ),
        (
            "win.cr",
            &["win32", "windows", "msvc", "x86_64"],
            &["darwin", "unix", "gnu"],
        ),
        (
            "web.cr",
            &["wasm", "wasm32", "wasi", "wasip1", "unix", "bits32"],
            &["aarch64", "bits64", "darwin"],
        ),
    ] {
        s.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app","name":path}}));
        check(s.target(uri), yes, no);
    }
}

#[test]
fn native_platform_is_available_without_workspace_settings() {
    let s = Server::default();
    let target = s.target("file:///file.cr");
    assert_eq!(flag(target, "unix"), Some(cfg!(unix)));
    assert_eq!(flag(target, "win32"), Some(cfg!(windows)));
    assert_eq!(
        flag(target, "bits64"),
        Some(cfg!(target_pointer_width = "64"))
    );
}

#[test]
fn obsolete_display_options_do_not_break_entrypoint_selection() {
    let mut server = Server::default();
    server.request(json!({"method":"initialize","params":{"workspaceFolders":[
        {"uri":"file:///app", "microlite":{"compactUnknowns":"invalid",
            "entrypoints":[{"path":"one.cr"},{"path":"two.cr","flags":["preview"]}]}}
    ]}}));
    server.request(json!({"method":"microlite/selectEntrypoint","params":{
        "rootUri":"file:///app", "name":"two.cr"
    }}));
    assert_eq!(
        flag(server.target("file:///app/view.cr"), "preview"),
        Some(true)
    );
}
