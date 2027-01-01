//! The server side of HTTP and of WebSockets, as far as a tool needs it: requests without a body, and messages in text.

use std::io::{BufRead, Error, ErrorKind, Read, Result};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use sha1::{Digest, Sha1};

/// A longer request is none of a tool.
const LONGEST_HEAD: u64 = 64 << 10;
/// A longer message is none of a tool. The browser itself takes no more either.
const LONGEST_MESSAGE: u64 = 100 << 20;

/// A request.
pub struct Head {
    pub path: String,
    headers: Vec<(String, String)>,
}

fn bad(text: &str) -> Error {
    Error::new(ErrorKind::InvalidData, text)
}

impl Head {
    /// Reads the next request. None at the end of the connection.
    pub fn read(reader: &mut impl BufRead) -> Result<Option<Self>> {
        let mut lines = Vec::new();
        let mut reader = reader.take(LONGEST_HEAD);
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return if lines.is_empty() { Ok(None) } else { Err(bad("the request has no end")) };
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            lines.push(line.to_owned());
        }
        let mut lines = lines.into_iter();
        let first = lines.next().ok_or_else(|| bad("the request is empty"))?;
        let mut words = first.split(' ');
        let (Some(_), Some(path)) = (words.next(), words.next()) else {
            return Err(bad("the request names no address"));
        };
        let pair = |line: String| {
            line.split_once(':').map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        };
        Ok(Some(Self { path: path.to_owned(), headers: lines.filter_map(pair).collect() }))
    }

    /// A header by its name in small letters.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(other, _)| other == name).map(|(_, value)| value.as_str())
    }
}

pub fn answer(status: u16, kind: &str, body: &str) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Service Unavailable",
    };
    let length = body.len();
    format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\n\r\n{body}")
        .into_bytes()
}

/// The answer to a request for a WebSocket.
pub fn welcome(key: &str) -> Vec<u8> {
    const NAME: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let accept = BASE64_STANDARD.encode(Sha1::digest(format!("{key}{NAME}")));
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )
    .into_bytes()
}

pub enum Message {
    Text(String),
    Ping(Vec<u8>),
    /// Nothing that needs an answer.
    Other,
}

impl Message {
    pub const TEXT: u8 = 1;
    pub const CLOSE: u8 = 8;
    const PING: u8 = 9;
    pub const PONG: u8 = 10;

    /// Reads the next message. None when the tool closes.
    pub fn read(reader: &mut impl Read) -> Result<Option<Self>> {
        let mut whole = Vec::new();
        loop {
            let mut start = [0; 2];
            if let Err(error) = reader.read_exact(&mut start) {
                // Most tools end without a word.
                return if error.kind() == ErrorKind::UnexpectedEof { Ok(None) } else { Err(error) };
            }
            let (is_last, kind) = (start[0] & 0x80 != 0, start[0] & 0x0f);
            if start[1] & 0x80 == 0 {
                return Err(bad("a tool must mask what it sends"));
            }
            let mut long = [0; 8];
            let length = match start[1] & 0x7f {
                126 => {
                    reader.read_exact(&mut long[6..])?;
                    u64::from_be_bytes(long)
                }
                127 => {
                    reader.read_exact(&mut long)?;
                    u64::from_be_bytes(long)
                }
                short => u64::from(short),
            };
            if whole.len() as u64 + length > LONGEST_MESSAGE {
                return Err(bad("the message is too long"));
            }
            let mut mask = [0; 4];
            reader.read_exact(&mut mask)?;
            let mut data = Vec::new();
            reader.take(length).read_to_end(&mut data)?;
            if data.len() as u64 != length {
                return Ok(None);
            }
            data.iter_mut().zip(mask.iter().cycle()).for_each(|(byte, mask)| *byte ^= mask);
            match kind {
                // Those of the connection can come between the parts of a message.
                Self::CLOSE => return Ok(None),
                Self::PING => return Ok(Some(Self::Ping(data))),
                Self::PONG => return Ok(Some(Self::Other)),
                _ => whole.extend(data),
            }
            if is_last {
                return String::from_utf8(whole)
                    .map(|text| Some(Self::Text(text)))
                    .map_err(|_| bad("no text"));
            }
        }
    }
}

/// A message to the tool in one piece.
pub fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80 | kind];
    match data.len() {
        length @ 0..=125 => out.push(length as u8),
        length @ 126..=0xffff => {
            out.push(126);
            out.extend((length as u16).to_be_bytes());
        }
        length => {
            out.push(127);
            out.extend((length as u64).to_be_bytes());
        }
    }
    out.extend(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(kind: u8, is_last: bool, data: &[u8]) -> Vec<u8> {
        let mut out = frame(kind, data);
        out[0] = kind | if is_last { 0x80 } else { 0 };
        out[1] |= 0x80;
        let at = out.len() - data.len();
        let mask = [1, 2, 3, 4];
        out[at..].iter_mut().zip(mask.iter().cycle()).for_each(|(byte, mask)| *byte ^= mask);
        out.splice(at..at, mask);
        out
    }

    #[test]
    fn requests_are_read_one_after_the_other() {
        let text = "GET /json HTTP/1.1\r\nHost: a:1\r\n\r\nGET /b HTTP/1.1\r\n\r\n";
        let mut reader = text.as_bytes();
        let first = Head::read(&mut reader).unwrap().unwrap();
        assert_eq!(
            (first.path.as_str(), first.get("host"), first.get("origin")),
            ("/json", Some("a:1"), None)
        );
        assert_eq!(Head::read(&mut reader).unwrap().unwrap().path, "/b");
        assert!(Head::read(&mut reader).unwrap().is_none());
        for wrong in ["\r\n", "GET\r\n\r\n", "GET /a HTTP/1.1\r\nHost"] {
            assert!(Head::read(&mut wrong.as_bytes()).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn a_key_gets_the_answer_of_the_standard() {
        let text = String::from_utf8(welcome("dGhlIHNhbXBsZSBub25jZQ==")).unwrap();
        assert!(text.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"), "{text}");
    }

    #[test]
    fn messages_come_in_parts_and_lengths() {
        for length in [0, 125, 126, 70_000] {
            let text = "x".repeat(length);
            let bytes = masked(Message::TEXT, true, text.as_bytes());
            let Ok(Some(Message::Text(found))) = Message::read(&mut bytes.as_slice()) else {
                panic!("{length}")
            };
            assert_eq!(found, text);
        }
        let parts = [masked(Message::TEXT, false, b"one "), masked(0, true, b"two")].concat();
        let Ok(Some(Message::Text(text))) = Message::read(&mut parts.as_slice()) else { panic!() };
        assert_eq!(text, "one two");
        let ping = masked(Message::PING, true, b"p");
        assert!(matches!(Message::read(&mut ping.as_slice()), Ok(Some(Message::Ping(data))) if data == b"p"));
        let close = masked(Message::CLOSE, true, &[]);
        assert!(matches!(Message::read(&mut close.as_slice()), Ok(None)));
        // A length that is a lie costs no memory.
        let lie = [0x81, 0xff, 0, 0, 0, 0, 0xff, 0, 0, 0, 1, 2, 3, 4];
        assert!(Message::read(&mut lie.as_slice()).is_err());
        assert!(Message::read(&mut frame(Message::TEXT, b"no mask").as_slice()).is_err());
    }
}
