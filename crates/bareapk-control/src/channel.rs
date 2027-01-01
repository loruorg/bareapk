use std::io::{self, BufReader, BufWriter, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Event, Failure, Reply, Request, SessionOptions};

/// Bytes that travel beside a message.
pub type Payload = Vec<u8>;

/// A message of the controller.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum FromController {
    /// The first message: what to start.
    Start {
        /// Options of the session.
        options: Box<SessionOptions>,
        /// File for the screen, when the controller wants to see it.
        frames: Option<std::path::PathBuf>,
    },
    /// A request with a number that the reply repeats.
    Ask {
        /// Number of the request.
        id: u64,
        /// The request.
        body: Request,
    },
}

/// A message of the session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum FromSession {
    /// The session is ready for requests.
    Ready,
    /// The session could not start.
    Refused {
        /// Why.
        failure: Failure,
    },
    /// Answer to a request.
    Answer {
        /// Number of the request.
        id: u64,
        /// The answer.
        body: Result<Reply, Failure>,
    },
    /// Something happened.
    Happened {
        /// What.
        event: Event,
    },
}

const MAX_TEXT: u32 = 64 << 20;
const MAX_PAYLOAD: u32 = 1 << 30;

/// The two directions of a connection.
#[derive(Debug)]
pub struct Channel<R: Read, W: Write> {
    /// Reads messages.
    pub receiver: Receiver<R>,
    /// Writes messages.
    pub sender: Sender<W>,
}

impl<R: Read, W: Write> Channel<R, W> {
    /// Makes a channel from two byte streams.
    pub fn new(reader: R, writer: W) -> Self {
        Self { receiver: Receiver(BufReader::new(reader)), sender: Sender(BufWriter::new(writer)) }
    }
}

/// Reads messages from a byte stream.
#[derive(Debug)]
pub struct Receiver<R: Read>(BufReader<R>);

impl<R: Read> Receiver<R> {
    /// The next message, or `None` when the other side has closed the stream between two messages.
    pub fn receive<M: DeserializeOwned>(&mut self) -> io::Result<Option<(M, Payload)>> {
        let mut head = [0; 8];
        let mut filled = 0;
        while filled < head.len() {
            match self.0.read(&mut head[filled..]) {
                Ok(0) if filled == 0 => return Ok(None),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let [a, b, c, d, e, f, g, h] = head;
        let (text, payload) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes([e, f, g, h]));
        if text > MAX_TEXT || payload > MAX_PAYLOAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a control message is too long"));
        }
        let text = self.take(text)?;
        let payload = self.take(payload)?;
        let message = serde_json::from_slice(&text).map_err(|error| {
            io::Error::new(io::ErrorKind::InvalidData, format!("unknown control message: {error}"))
        })?;
        Ok(Some((message, payload)))
    }

    /// Reads a counted part. Memory grows with the bytes that arrive, so a wrong length cannot exhaust it.
    fn take(&mut self, length: u32) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let read = self.0.by_ref().take(u64::from(length)).read_to_end(&mut bytes)?;
        if read == length as usize { Ok(bytes) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
    }
}

/// Writes messages to a byte stream.
#[derive(Debug)]
pub struct Sender<W: Write>(BufWriter<W>);

impl<W: Write> Sender<W> {
    /// Sends a message with bytes beside it.
    pub fn send<M: Serialize>(&mut self, message: &M, payload: &[u8]) -> io::Result<()> {
        let text = serde_json::to_vec(message)?;
        let length = |part: usize, limit: u32| {
            u32::try_from(part)
                .ok()
                .filter(|length| *length <= limit)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a control message is too long"))
        };
        self.0.write_all(&length(text.len(), MAX_TEXT)?.to_le_bytes())?;
        self.0.write_all(&length(payload.len(), MAX_PAYLOAD)?.to_le_bytes())?;
        self.0.write_all(&text)?;
        self.0.write_all(payload)?;
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FailureKind, LogLevel, PointerAction};

    fn round_trip<M: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(messages: &[(M, Payload)]) {
        let mut bytes = Vec::new();
        let mut sender = Sender(BufWriter::new(&mut bytes));
        for (message, payload) in messages {
            sender.send(message, payload).unwrap();
        }
        drop(sender);
        let mut receiver = Receiver(BufReader::new(bytes.as_slice()));
        for expected in messages {
            assert_eq!(receiver.receive::<M>().unwrap().as_ref(), Some(expected));
        }
        assert_eq!(receiver.receive::<M>().unwrap(), None);
    }

    #[test]
    fn messages_survive_the_way() {
        round_trip(&[
            (
                FromController::Start {
                    options: Box::new(SessionOptions::new("/image", "/app.apk", "/profile")),
                    frames: Some("/tmp/frames".into()),
                },
                vec![],
            ),
            (
                FromController::Ask {
                    id: 1,
                    body: Request::Pointer {
                        action: PointerAction::Down,
                        id: 0,
                        x: 1.5,
                        y: 2.0,
                        pressure: 1.0,
                    },
                },
                vec![],
            ),
            (FromController::Ask { id: 2, body: Request::Logs { level: LogLevel::Warn, limit: 10 } }, vec![]),
        ]);
        round_trip(&[
            (
                FromSession::Answer {
                    id: 1,
                    body: Ok(Reply::Screenshot { width: 1, height: 1, is_secure: false }),
                },
                vec![1, 2, 3, 4],
            ),
            (
                FromSession::Answer { id: 2, body: Err(Failure::new(FailureKind::NotFound, "no view")) },
                vec![],
            ),
        ]);
    }

    #[test]
    fn a_cut_message_is_an_error() {
        let mut bytes = Vec::new();
        Sender(BufWriter::new(&mut bytes)).send(&FromSession::Ready, &[9; 10]).unwrap();
        for length in 1..bytes.len() {
            let mut receiver = Receiver(BufReader::new(&bytes[..length]));
            assert!(receiver.receive::<FromSession>().is_err(), "{length} bytes");
        }
    }

    #[test]
    fn a_false_length_is_refused() {
        let mut receiver = Receiver(BufReader::new([0xff; 8].as_slice()));
        assert_eq!(receiver.receive::<FromSession>().unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
