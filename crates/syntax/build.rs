use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=../../grammar");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let generate = |program: &str| {
        Command::new(program)
            .current_dir("../../grammar")
            .args(["generate", "--abi", "14", "--output"])
            .arg(&out)
            .status()
    };
    // npm installs the CLI on Windows as a batch shim, which Command only
    // finds with its extension.
    let status = match generate("tree-sitter") {
        Err(error) if cfg!(windows) && error.kind() == std::io::ErrorKind::NotFound => {
            generate("tree-sitter.cmd")
        }
        result => result,
    }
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
