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

// A busy scheduler must still hear cancellation behind a burst of edits.
// Allow at most 8 MiB of small frames in the channel, while keeping the
// original eight slots for large documents (up to 64 MiB each).
const WINDOW: usize = 128;
const SMALL: usize = 64 * 1024;
const LARGE_SLOTS: usize = 8;

struct LargeSlot(mpsc::SyncSender<()>);

impl Drop for LargeSlot {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

pub(super) struct Request {
    pub message: Value,
    pub cancelled: Option<Arc<AtomicBool>>,
    _slot: Option<LargeSlot>,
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
        Ok(Request {
            message,
            cancelled,
            _slot: None,
        })
    }
}

pub(super) fn reader() -> mpsc::Receiver<Frame> {
    let (tx, rx) = mpsc::sync_channel(WINDOW);
    std::thread::spawn(move || pump(io::stdin().lock(), tx));
    rx
}

fn pump(mut input: impl BufRead, tx: mpsc::SyncSender<Frame>) {
    let mut reader = Reader::default();
    let (release, slots) = mpsc::sync_channel(LARGE_SLOTS);
    for _ in 0..LARGE_SLOTS {
        release.send(()).unwrap();
    }
    loop {
        match read_frame(&mut input) {
            Ok(Some(message)) => {
                let mut request = reader.decode(&message);
                if message.len() > SMALL
                    && let Ok(request) = &mut request
                {
                    slots.recv().unwrap();
                    request._slot = Some(LargeSlot(release.clone()));
                }
                if tx.send(Ok(request)).is_err() {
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
    fn a_burst_can_be_cancelled_while_the_scheduler_is_busy() {
        let mut input = Vec::new();
        let mut send = |value| write_message(&mut input, &value).unwrap();
        send(json!({"id":0,"method":"textDocument/references"}));
        for id in 1..=32 {
            send(json!({"id":id,"method":"textDocument/hover"}));
        }
        send(json!({"method":"$/cancelRequest","params":{"id":0}}));
        let (tx, rx) = mpsc::sync_channel(WINDOW);
        let (done, ready) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            pump(input.as_slice(), tx);
            done.send(()).unwrap();
        });
        let current = rx.recv().unwrap().unwrap().unwrap();
        // No second receive before the reader sees the cancellation. A
        // timeout is just a deadlock guard if backpressure regresses.
        let drained = ready.recv_timeout(std::time::Duration::from_secs(5));
        let cancelled = current.cancelled.unwrap().load(Ordering::Relaxed);
        let pending: Vec<_> = rx.into_iter().map(|r| r.unwrap().unwrap()).collect();
        worker.join().unwrap();
        drained.unwrap();
        assert!(cancelled);
        assert_eq!(pending.len(), 33);
        for (i, request) in pending[..32].iter().enumerate() {
            assert_eq!(request.message["id"], i + 1);
            assert!(!request.cancelled.as_ref().unwrap().load(Ordering::Relaxed));
        }
        assert_eq!(pending[32].message["method"], "$/cancelRequest");
    }

    #[test]
    fn large_frame_slots_are_released_as_the_scheduler_drops_requests() {
        let mut input = Vec::new();
        let text = " ".repeat(SMALL);
        for version in 1..=LARGE_SLOTS * 2 {
            write_message(&mut input, &json!({"method":"textDocument/didChange","params":{
                "textDocument":{"uri":"untitled:doc","version":version},"contentChanges":[{"text":text}]}})).unwrap();
        }
        let (tx, rx) = mpsc::sync_channel(WINDOW);
        let worker = std::thread::spawn(move || pump(input.as_slice(), tx));
        for version in 1..=LARGE_SLOTS * 2 {
            let request = rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(request._slot.is_some());
            assert_eq!(
                request.message["params"]["textDocument"]["version"],
                version
            );
        }
        worker.join().unwrap();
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
