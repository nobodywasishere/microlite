//! Native hosts for the same JSON-RPC engine used by the editor worker.
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    sync::mpsc,
};
use url::Url;
use uvite::Server;

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => serve(),
        [flag] if flag == "--stdio" => serve(),
        [cmd, location] if cmd == "inspect" => inspect(location),
        [flag] if flag == "--help" || flag == "-h" => {
            println!("uvite [--stdio]\nuvite inspect PATH:LINE:COLUMN (1-based UTF-16)");
            Ok(())
        }
        _ => Err(io::Error::other(
            "usage: uvite [--stdio] | inspect PATH:LINE:COLUMN",
        )),
    }
}

fn read_message(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length
        .filter(|n| *n <= 64 * 1024 * 1024)
        .ok_or_else(|| io::Error::other("missing, invalid or excessive Content-Length"))?;
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

fn file_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

fn roots(params: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<_> = params["workspaceFolders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|folder| file_path(folder["uri"].as_str()?))
        .collect();
    if roots.is_empty() {
        roots.extend(params["rootUri"].as_str().and_then(file_path));
    }
    roots
}

fn disk_file(server: &mut Server, uri: &str, path: &Path, deleted: bool) {
    let text = if deleted {
        None
    } else {
        match fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return,
        }
    };
    server.request(json!({"method":"uvite/file", "params":{"uri":uri, "text":text}}));
}

// Own the directory stack here. No symlink traversal or queue of file contents.
fn files(mut roots: Vec<PathBuf>) -> impl Iterator<Item = PathBuf> {
    std::iter::from_fn(move || {
        while let Some(dir) = roots.pop() {
            if dir.is_file() {
                return Some(dir);
            }
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    let path = entry.path();
                    if kind.is_dir() {
                        if !matches!(entry.file_name().to_str(), Some(".git" | "node_modules")) {
                            roots.push(path);
                        }
                    } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "cr") {
                        roots.push(path);
                    }
                }
            }
        }
        None
    })
    .take(10_000)
}

fn index(server: &mut Server, path: &Path) {
    if let Ok(uri) = Url::from_file_path(path) {
        disk_file(server, uri.as_str(), path, false);
    }
}

fn update(server: &mut Server, message: &Value) {
    let params = &message["params"];
    let mut refresh = |uri: &Value, deleted| {
        if let Some(uri) = uri.as_str()
            && let Some(path) = file_path(uri)
        {
            disk_file(server, uri, &path, deleted);
        }
    };
    match message["method"].as_str() {
        Some("workspace/didChangeWatchedFiles") => {
            for change in params["changes"].as_array().into_iter().flatten() {
                refresh(&change["uri"], change["type"] == 3);
            }
        }
        Some("textDocument/didClose" | "textDocument/didSave") => {
            refresh(&params["textDocument"]["uri"], false);
        }
        _ => {}
    }
}

fn serve() -> io::Result<()> {
    // Only stdin blocks. Bound the queue and give incoming edits priority
    // between small batches of disk files.
    let (tx, rx) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            match read_message(&mut stdin) {
                Ok(Some(message)) => {
                    if tx.send(Ok(message)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    break;
                }
            }
        }
    });

    let mut server = Server::default();
    let mut output = io::stdout().lock();
    let mut pending = files(Vec::new()).peekable();
    loop {
        for path in pending.by_ref().take(8) {
            index(&mut server, &path);
        }
        let message = if pending.peek().is_some() {
            match rx.try_recv() {
                Ok(message) => message?,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else {
            let Ok(message) = rx.recv() else { break };
            message?
        };
        match message["method"].as_str() {
            Some("exit") => break,
            Some("initialize") => pending = files(roots(&message["params"])).peekable(),
            _ => update(&mut server, &message),
        }
        if let Some(response) = server.request(message) {
            write_message(&mut output, &response)?;
        }
    }
    Ok(())
}

fn parse_location(location: &str) -> io::Result<(&str, usize, usize)> {
    let mut parts = location.rsplitn(3, ':');
    let mut coordinate = || parts.next()?.parse::<usize>().ok()?.checked_sub(1);
    let err = || io::Error::other("expected PATH:LINE:COLUMN with 1-based UTF-16 coordinates");
    let character = coordinate().ok_or_else(err)?;
    let line = coordinate().ok_or_else(err)?;
    let path = parts.next().filter(|s| !s.is_empty()).ok_or_else(err)?;
    Ok((path, line, character))
}

fn inspect(location: &str) -> io::Result<()> {
    let (path, line, character) = parse_location(location)?;
    let path = fs::canonicalize(path)?;
    let text = fs::read_to_string(&path)?;
    let uri = Url::from_file_path(&path).map_err(|_| io::Error::other("invalid file path"))?;
    let parent = path.parent().unwrap();
    let root = parent
        .ancestors()
        .find(|dir| dir.join("shard.yml").is_file())
        .unwrap_or(parent);
    let mut server = Server::default();
    server.request(json!({"id":0,"method":"initialize","params":{}}));
    for file in files(vec![root.to_owned()]) {
        if file != path {
            index(&mut server, &file);
        }
    }
    server.request(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri.as_str(), "text":text, "version":1, "languageId":"crystal"
        }}}),
    );
    let mut result = json!({});
    for (id, method) in [(1, "definition"), (2, "hover")] {
        let response = server.request(json!({"id":id,"method":format!("textDocument/{method}"),
            "params":{"textDocument":{"uri":uri.as_str()},"position":{"line":line,"character":character}}}))
            .ok_or_else(|| io::Error::other("missing response"))?;
        if let Some(error) = response.get("error") {
            return Err(io::Error::other(error.to_string()));
        }
        result[method] = response["result"].clone();
    }
    println!("{result:#}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_use_byte_length_and_do_not_consume_the_next_request() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &json!("🦀")).unwrap();
        write_message(&mut bytes, &json!(42)).unwrap();
        assert!(bytes.starts_with(b"Content-Length: 6\r\n\r\n"));
        let mut input = bytes.as_slice();
        assert_eq!(read_message(&mut input).unwrap(), Some(json!("🦀")));
        assert_eq!(read_message(&mut input).unwrap(), Some(json!(42)));
        assert!(read_message(&mut input).unwrap().is_none());
    }

    #[test]
    fn accepts_extra_headers_and_rejects_bad_lengths() {
        let input = b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(
            read_message(&mut input.as_slice()).unwrap(),
            Some(json!({}))
        );
        assert!(read_message(&mut b"Content-Length: -1\r\n\r\n".as_slice()).is_err());
    }

    #[test]
    fn splits_locations_from_the_right() {
        assert_eq!(
            parse_location(r"C:\path with spaces\source.cr:1:3").unwrap(),
            (r"C:\path with spaces\source.cr", 0, 2)
        );
        assert!(parse_location("file.cr:0:1").is_err());
    }
}
