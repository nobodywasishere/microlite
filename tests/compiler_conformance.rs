//! Differential checks for declaration summaries. Run with Crystal on PATH:
//! cargo test --test compiler_conformance -- --ignored
use microlite::Server;
use serde_json::json;
use std::{fs, process::Command};

fn check(lib: &str, setup: &str, expression: &str, expected: Option<&str>) {
    let dir = std::env::temp_dir().join(format!("microlite-conformance-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let evaluation = format!("{setup}value = {expression}\nvalue");
    let check = expected.map_or(String::new(), |ty| {
        format!("\ndef verify(arg : {ty}); end\nverify(value)")
    });
    fs::write(dir.join("lib.cr"), lib).unwrap();
    fs::write(
        dir.join("main.cr"),
        format!("require \"./lib\"\n{evaluation}{check}"),
    )
    .unwrap();
    let output = Command::new("crystal")
        .args(["build", "--no-codegen", "main.cr"])
        .current_dir(&dir)
        .output()
        .unwrap();
    for file in ["lib.cr", "main.cr"] {
        fs::remove_file(dir.join(file)).unwrap();
    }
    fs::remove_dir(dir).unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    if expected.is_some() {
        assert!(output.status.success(), "{lib}\n{errors}");
    } else {
        assert!(
            !output.status.success() && errors.contains("undefined method 'fake'"),
            "{errors}"
        );
    }
    for (prefix, open_lib) in [
        (lib, false),
        ("require \"./lib\"", false),
        ("require \"./lib\"", true),
    ] {
        let mut server = Server::default();
        let open = |uri: &str, text: &str| json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"version":1}}});
        if prefix != lib {
            server.index_source("file:///lib.cr", Some(lib), None);
            if open_lib {
                server.request(open("file:///lib.cr", lib));
            }
        }
        let uri = "file:///main.cr";
        server.request(open(uri, &format!("{prefix}\n{evaluation}")));
        let (method, line, character) = if expected.is_some() {
            (
                "hover",
                prefix.lines().count() + setup.lines().count() + 1,
                1,
            )
        } else {
            (
                "definition",
                prefix.lines().count() + setup.lines().count(),
                "value = ".len() + expression.rfind('.').unwrap() + 2,
            )
        };
        let response = server.request(json!({"id":1,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":uri},"position":{"line":line,"character":character}}})).unwrap();
        let result = &response["result"];
        if let Some(ty) = expected {
            assert_eq!(
                result["contents"]["value"],
                format!("value : {ty}"),
                "{lib}\n{prefix}\n{response}"
            );
        } else {
            assert_eq!(result, &json!([]), "{response}");
        }
    }
}

#[test]
#[ignore = "requires the Crystal compiler"]
fn dispatch_and_expansion_agree_with_crystal_across_file_boundaries() {
    check(
        "class ConformanceBox\n macro expose(name)\n def {{name.id}} : Int32; 1; end\n end\n expose count\nend",
        "",
        "ConformanceBox.new.count",
        Some("Int32"),
    );
    check(
        "class ConformanceBox(T)\n def identity : self; self; end\nend",
        "",
        "ConformanceBox(Int32).new.identity",
        Some("ConformanceBox(Int32)"),
    );
    for name in ["try", "transform"] {
        for (body, ty) in [
            (": Bool; true", "Bool"),
            ("; yield self", "String"),
            ("; yield({1})", "Int32"),
        ] {
            let lib = format!(
                "class Basket\n def [](key : Int32) : String; \"x\"; end\n def {name}(&) {body}; end\nend\nclass Client\n def basket : Basket; Basket.new; end\n def run; basket.{name}(&.[0]); end\nend"
            );
            check(&lib, "", "Client.new.run", Some(ty));
        }
    }
    let lib = "class Device\n macro record(name, field)\n struct {{name.id}}\n def actual : Bool; true; end\n end\n end\nend";
    let setup = "class Device\n record Packet, fake : String\nend\n";
    check(lib, setup, "Device::Packet.new.actual", Some("Bool"));
    check(lib, setup, "Device::Packet.new.fake", None);
}
