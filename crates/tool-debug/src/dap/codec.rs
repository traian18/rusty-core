//! The Debug Adapter Protocol's wire format: a `Content-Length` header, a
//! blank line, then that many bytes of JSON.

use std::io;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};

/// The largest message accepted; a bigger one is a broken adapter.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// The next message, or `None` at a clean end of stream.
pub async fn read_message<R: AsyncBufRead + Unpin>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return if length.is_none() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "stream ended in a header",
                ))
            };
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let parsed = value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| invalid("bad Content-Length"))?;
                length = Some(parsed);
            }
        }
    }
    let length = length.ok_or_else(|| invalid("message without Content-Length"))?;
    if length > MAX_MESSAGE_BYTES {
        return Err(invalid("message too large"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| invalid(&e.to_string()))
}

/// `message` framed for the wire.
pub fn encode(message: &Value) -> Vec<u8> {
    let body = message.to_string();
    let mut framed = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    framed.extend_from_slice(body.as_bytes());
    framed
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn messages_round_trip_and_extra_headers_are_ignored() {
        let mut bytes = encode(&json!({"seq": 1, "type": "event", "event": "initialized"}));
        bytes.extend_from_slice(b"Content-Type: x\r\nContent-Length: 2\r\n\r\n{}");
        let mut reader = BufReader::new(bytes.as_slice());
        let first = read_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(first["event"], "initialized");
        assert_eq!(read_message(&mut reader).await.unwrap().unwrap(), json!({}));
        assert!(read_message(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_body_longer_than_the_stream_is_an_error() {
        let mut reader = BufReader::new(&b"Content-Length: 10\r\n\r\n{}"[..]);
        assert!(read_message(&mut reader).await.is_err());
    }

    #[tokio::test]
    async fn unicode_lengths_are_counted_in_bytes() {
        let bytes = encode(&json!({"output": "héllo ✓"}));
        let mut reader = BufReader::new(bytes.as_slice());
        let message = read_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(message["output"], "héllo ✓");
    }
}
