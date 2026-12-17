use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=../../grammar");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let status = Command::new("tree-sitter")
        .current_dir("../../grammar")
        .args(["generate", "--abi", "14", "--output"])
        .arg(&out)
        .status()
        .expect("install tree-sitter CLI 0.27.2 and Node.js");
    assert!(status.success(), "failed to generate the Crystal parser");

    // The generated parser uses C11 initializers. MSVC otherwise defaults
    // to its legacy C dialect and the current Windows code page.
    let mut build = cc::Build::new();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        build.std("c11").flag("/utf-8");
    }
    build
        .include(&out)
        .file(out.join("parser.c"))
        .file("../../grammar/src/scanner.c")
        .warnings(false)
        .compile("tree-sitter-crystal");
}
