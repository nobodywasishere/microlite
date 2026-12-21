//! cargo run --release --example programs -- ../ameba
//! Inspect tracked workspace inputs only. No generators or dependency installs.
use microlite::Server;
use serde_json::json;
use std::{fs, path::PathBuf, process::Command, time::Instant};

fn main() {
    let dir = PathBuf::from(std::env::args_os().nth(1).expect("checkout"));
    let files = Command::new("git")
        .current_dir(&dir)
        .args(["ls-files", "-z", "--", "*.cr", "shard.yml", "*/shard.yml"])
        .output()
        .unwrap();
    assert!(files.status.success());
    let root = format!(
        "file:///{}",
        dir.canonicalize()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
    );
    let mut server = Server::default();
    server.request(
        json!({"id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root}]}}),
    );
    let start = Instant::now();
    for path in String::from_utf8(files.stdout)
        .unwrap()
        .split_terminator('\0')
    {
        let text = fs::read_to_string(dir.join(path)).unwrap();
        server.index_source(&format!("{root}/{path}"), Some(&text), None);
    }
    eprintln!("index {:?}", start.elapsed());
    let start = Instant::now();
    let report = server.inspect_programs();
    eprintln!("inspect {:?}", start.elapsed());
    println!("{report}");
}
