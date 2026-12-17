//! Stdio LSP framing and the bounded stdin queue.
use serde_json::Value;
use std::{
    io::{self, BufRead, Read, Write},
    sync::mpsc,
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

pub(super) fn reader() -> mpsc::Receiver<io::Result<Vec<u8>>> {
    // Only stdin blocks. Bound the queue and give incoming edits priority
    // between small batches of disk files.
    let (tx, rx) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            match read_frame(&mut stdin) {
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
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
