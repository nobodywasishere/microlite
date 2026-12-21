// Project and SDK snapshots persist derived data, so changes in collection
// semantics matter even when the serialized Rust types remain identical.
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    process::Command,
};

fn fingerprint(path: &Path, hash: &mut DefaultHasher) {
    path.file_name().unwrap().hash(hash);
    if path.is_dir() {
        let mut children: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        children.sort();
        for child in children {
            if child.is_dir() || child.extension().is_some_and(|ext| ext == "rs") {
                fingerprint(&child, hash);
            }
        }
    } else {
        fs::read(path).unwrap().hash(hash);
    }
}

fn main() {
    let mut hash = DefaultHasher::new();
    // Runtime keys use DefaultHasher, whose algorithm can change with rustc.
    let version = Command::new(env::var_os("RUSTC").unwrap())
        .arg("--version")
        .output()
        .unwrap();
    assert!(version.status.success());
    version.stdout.hash(&mut hash);
    for path in [
        "build.rs",
        "src",
        "../syntax/src",
        "../types/src",
        "../target/src",
        "../macro-values/src",
        "../macros/src",
        "../world/src",
        "../analysis/src/engine.rs",
        "../analysis/src/engine/discovery.rs",
        "../../stdlib.txt",
        "../analysis/src/engine/graph_cache.rs",
        "../analysis/src/engine/sync.rs",
        "../../grammar/grammar.js",
        "../../grammar/src/scanner.c",
        "../../Cargo.lock",
    ] {
        println!("cargo:rerun-if-changed={path}");
        fingerprint(Path::new(path), &mut hash);
    }
    println!("cargo:rustc-env=MICROLITE_CACHE_ID={:016x}", hash.finish());
}
