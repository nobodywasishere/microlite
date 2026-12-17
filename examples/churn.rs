//! cargo run --release --features trace-types --example churn -- 2000
//! Type a different restriction one character at a time in one open document.

fn main() {
    use serde_json::json;
    use std::process::{Command, id};

    let cycles = std::env::args().nth(1).map_or(2000, |n| n.parse().unwrap());
    let mut server = microlite::Server::default();
    let uri = "file:///churn.cr";
    let mut version = 1;
    server.request(json!({"method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"version":version,"text":""}
    }}));

    println!("cycles\tchanges\tpaths\ttypes\trss_kib");
    for cycle in 0..=cycles {
        if cycle > 0 {
            let ty = format!("Array(Item{cycle})");
            for end in 1..=ty.len() {
                let text = format!(
                    "struct Item{cycle}\nend\ndef test(value{cycle} : {})\n  value{cycle}\nend\n",
                    &ty[..end]
                );
                version += 1;
                server.request(json!({"method":"textDocument/didChange","params":{
                    "textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]
                }}));
            }
            let reply = server
                .request(json!({"id":cycle,"method":"textDocument/hover","params":{
                    "textDocument":{"uri":uri},"position":{"line":3,"character":3}
                }}))
                .unwrap();
            assert_eq!(
                reply["result"]["contents"]["value"],
                format!("value{cycle} : {ty}"),
                "{reply}"
            );
            // The optional spelling trace itself would otherwise grow on every edit.
            drop(microlite::take_type_trace());
        }
        if cycle == 100 || cycle % 500 == 0 || cycle == cycles {
            let (paths, types) = microlite::live_type_counts();
            let rss = Command::new("ps")
                .args(["-o", "rss=", "-p", &id().to_string()])
                .output()
                .ok()
                .and_then(|out| {
                    std::str::from_utf8(&out.stdout)
                        .ok()?
                        .trim()
                        .parse::<u64>()
                        .ok()
                })
                .map_or_else(|| "n/a".into(), |kb| kb.to_string());
            println!("{cycle}\t{}\t{paths}\t{types}\t{rss}", version - 1);
        }
    }
}
