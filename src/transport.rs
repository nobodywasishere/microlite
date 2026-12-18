//! Stdio LSP framing and the bounded stdin queue.
use serde_json::Value;
use std::{
    io::{self, BufRead, Read, Write},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

pub(super) fn read_frame(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    const MAX_HEADERS: u64 = 8192;
    let mut headers = (&mut *input).take(MAX_HEADERS);
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if headers.read_line(&mut line)? == 0 {
            if headers.limit() == MAX_HEADERS {
                return Ok(None);
            }
            return Err(io::Error::other("truncated or excessive LSP headers"));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            if length.is_some() {
                return Err(io::Error::other("duplicate Content-Length"));
            }
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| io::Error::other("invalid Content-Length"))?,
            );
        }
    }
    let length = length
        .filter(|n| *n <= 64 * 1024 * 1024)
        .ok_or_else(|| io::Error::other("missing, invalid or excessive Content-Length"))?;
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

pub(super) fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

pub(super) struct Request {
    pub message: Value,
    pub cancelled: Option<Arc<AtomicBool>>,
}

pub(super) type Frame = io::Result<serde_json::Result<Request>>;

// Only the reader can observe cancellation while analysis is running. A
// weak ticket expires when the request leaves the scheduler, so late cancels
// don't accumulate or poison a later request which reuses an ID.
#[derive(Default)]
pub(super) struct Reader {
    active: Vec<(Value, Value, Weak<AtomicBool>)>,
}

impl Reader {
    pub fn decode(&mut self, bytes: &[u8]) -> serde_json::Result<Request> {
        let message: Value = serde_json::from_slice(bytes)?;
        let method = message["method"].as_str().unwrap_or_default();
        self.active
            .retain(|(_, _, ticket)| ticket.strong_count() != 0);
        let mut cancelled = None;
        if let Some(id) = message.get("id") {
            if super::Server::is_query(method) {
                let flag = Arc::new(AtomicBool::new(false));
                self.active.push((
                    id.clone(),
                    message["params"]["workDoneToken"].clone(),
                    Arc::downgrade(&flag),
                ));
                cancelled = Some(flag);
            }
        } else if matches!(method, "$/cancelRequest" | "window/workDoneProgress/cancel") {
            for (id, token, ticket) in &self.active {
                let matches = if method == "$/cancelRequest" {
                    message["params"]["id"] == *id
                } else {
                    (token.is_string() || token.is_i64()) && message["params"]["token"] == *token
                };
                if matches && let Some(flag) = ticket.upgrade() {
                    flag.store(true, Ordering::Relaxed);
                }
            }
        }
        Ok(Request { message, cancelled })
    }
}

pub(super) fn reader() -> mpsc::Receiver<Frame> {
    // Only stdin blocks. Bound the queue and give incoming edits priority
    // between small batches of disk files.
    let (tx, rx) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let mut reader = Reader::default();
        loop {
            match read_frame(&mut stdin) {
                Ok(Some(message)) => {
                    if tx.send(Ok(reader.decode(&message))).is_err() {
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
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cancellation_reaches_live_queries_by_exact_id_or_progress_token() {
        let mut reader = Reader::default();
        let hover = br#"{"id":"1","method":"textDocument/hover"}"#;
        let first = reader.decode(hover).unwrap().cancelled.unwrap();
        let next = reader
            .decode(br#"{"id":1,"method":"textDocument/references","params":{"workDoneToken":0}}"#)
            .unwrap()
            .cancelled
            .unwrap();
        for stale in [
            r#"{"method":"$/cancelRequest","params":{"id":2}}"#,
            r#"{"method":"window/workDoneProgress/cancel","params":{"token":"0"}}"#,
            r#"{"method":"window/workDoneProgress/cancel","params":{}}"#,
        ] {
            reader.decode(stale.as_bytes()).unwrap();
            assert!(!first.load(Ordering::Relaxed));
            assert!(!next.load(Ordering::Relaxed));
        }
        let cancel = br#"{"method":"$/cancelRequest","params":{"id":"1"}}"#;
        reader.decode(cancel).unwrap();
        assert!(first.load(Ordering::Relaxed));
        assert!(!next.load(Ordering::Relaxed));
        drop(first);
        reader.decode(cancel).unwrap();
        let reused = reader.decode(hover).unwrap().cancelled.unwrap();
        reader
            .decode(br#"{"method":"window/workDoneProgress/cancel","params":{"token":0}}"#)
            .unwrap();
        assert!(next.load(Ordering::Relaxed));
        assert!(!reused.load(Ordering::Relaxed));
        drop((next, reused));
        assert!(
            reader
                .decode(br#"{"id":"1","method":"microlite/selectEntrypoint"}"#)
                .unwrap()
                .cancelled
                .is_none()
        );
        assert!(reader.active.is_empty());
    }

    #[test]
    fn frames_use_byte_length_and_do_not_consume_the_next_request() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &json!("🦀")).unwrap();
        write_message(&mut bytes, &json!(42)).unwrap();
        assert!(bytes.starts_with(b"Content-Length: 6\r\n\r\n"));
        let mut input = bytes.as_slice();
        assert_eq!(
            read_frame(&mut input).unwrap(),
            Some("\"🦀\"".as_bytes().to_vec())
        );
        assert_eq!(read_frame(&mut input).unwrap(), Some(b"42".to_vec()));
        assert!(read_frame(&mut input).unwrap().is_none());
    }

    #[test]
    fn accepts_extra_headers_and_rejects_bad_lengths() {
        let input = b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(
            read_frame(&mut input.as_slice()).unwrap(),
            Some(b"{}".to_vec())
        );
        assert!(read_frame(&mut b"Content-Length: -1\r\n\r\n".as_slice()).is_err());
        let excessive = format!("X: {}\r\nContent-Length: 2\r\n\r\n{{}}", "x".repeat(8192));
        assert!(read_frame(&mut excessive.as_bytes()).is_err());
    }
}
