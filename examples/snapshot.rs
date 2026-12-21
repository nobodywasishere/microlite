//! Replay raw JSON-RPC without the filesystem, timers or stdio host.
use microlite::Server;
use std::io::{self, BufRead, Write};

fn main() -> io::Result<()> {
    #[cfg(feature = "trace-types")]
    microlite_types::Limits::start();
    let mut server = Server::default();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let request: serde_json::Value = serde_json::from_str(&line?)?;
        if request.get("op").is_some() {
            server
                .host(serde_json::from_value(request)?)
                .expect("valid host operation");
            continue;
        }
        if let Some(reply) = server.request(request) {
            serde_json::to_writer(&mut out, &reply)?;
            writeln!(out)?;
        }
    }
    out.flush()?;
    #[cfg(feature = "trace-types")]
    if let Some(path) = std::env::args_os().nth(1) {
        let path = std::path::PathBuf::from(path);
        serde_json::to_writer(std::fs::File::create(&path)?, &microlite::take_type_trace())?;
        serde_json::to_writer(
            std::fs::File::create(path.with_extension("limits.json"))?,
            &microlite_types::Limits::take(),
        )?;
    }
    Ok(())
}
