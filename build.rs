use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=grammar");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let status = Command::new("tree-sitter")
        .current_dir("grammar")
        .args(["generate", "--abi", "14", "--output"])
        .arg(&out)
        .status()
        .expect("install tree-sitter CLI 0.27.2 and Node.js");
    assert!(status.success(), "failed to generate the Crystal parser");

    cc::Build::new()
        .include(&out)
        .file(out.join("parser.c"))
        .file("grammar/src/scanner.c")
        .warnings(false)
        .compile("tree-sitter-crystal");
}
