//! Replay raw JSON-RPC without the filesystem, timers or stdio host.
use microlite::Server;
use std::io::{self, BufRead, Write};

fn main() -> io::Result<()> {
    let mut server = Server::default();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let request = serde_json::from_str(&line?)?;
        if let Some(reply) = server.request(request) {
            serde_json::to_writer(&mut out, &reply)?;
            writeln!(out)?;
        }
    }
    out.flush()?;
    #[cfg(feature = "trace-types")]
    if let Some(path) = std::env::args_os().nth(1) {
        serde_json::to_writer(std::fs::File::create(path)?, &microlite::take_type_trace())?;
    }
    Ok(())
}
