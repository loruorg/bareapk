//! One of the many streams that share a connection.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

use crate::link::Link;
use crate::wire::Command;

/// Data that may wait for its reader before the other side has to stop sending.
const ROOM: usize = 1 << 20;

#[derive(Default)]
struct State {
    /// Number of the stream at the other side. Zero until the other side has said it.
    remote: u32,
    inbox: VecDeque<u8>,
    /// The other side waits for a sign that it may send again.
    owes_okay: bool,
    /// The other side takes the next message.
    may_send: bool,
    is_closed: bool,
}

/// A stream. Both directions end together, as the protocol has it.
pub(crate) struct Stream {
    link: Weak<Link>,
    local: u32,
    state: Mutex<State>,
    changed: Condvar,
    /// Held while a block that must stay together is sent in parts.
    whole: Mutex<()>,
}

impl Stream {
    /// A stream that the other side has opened, if it gave its number, or one that waits for an answer.
    pub fn new(link: &Arc<Link>, local: u32, remote: Option<u32>) -> Arc<Stream> {
        let state = State { remote: remote.unwrap_or(0), may_send: remote.is_some(), ..State::default() };
        Arc::new(Stream {
            link: Arc::downgrade(link),
            local,
            state: Mutex::new(state),
            changed: Condvar::new(),
            whole: Mutex::default(),
        })
    }

    /// The other side takes more, or has accepted the stream.
    pub fn on_okay(&self, remote: u32) {
        let mut state = self.state.lock();
        if state.remote == 0 {
            state.remote = remote;
        }
        state.may_send = true;
        self.changed.notify_all();
    }

    /// Data came. Says if the other side may send again at once.
    pub fn on_data(&self, data: &[u8]) -> bool {
        let mut state = self.state.lock();
        state.inbox.extend(data);
        state.owes_okay = state.inbox.len() > ROOM;
        self.changed.notify_all();
        !state.owes_okay
    }

    /// The stream or the connection is gone.
    pub fn on_close(&self) {
        self.state.lock().is_closed = true;
        self.changed.notify_all();
    }

    /// Waits until the stream ends or the time is over. True if it has ended.
    pub fn ends_within(&self, time: Duration) -> bool {
        let mut state = self.state.lock();
        self.changed.wait_while_for(&mut state, |s| !s.is_closed, time);
        state.is_closed
    }

    /// Waits for the answer to a stream that this side has opened. The other side can have sent all its data and ended since
    /// then, and the data still waits for its reader.
    pub fn is_accepted(&self, patience: Duration) -> bool {
        let mut state = self.state.lock();
        self.changed.wait_while_for(&mut state, |s| s.remote == 0 && !s.is_closed, patience);
        state.remote != 0
    }

    /// Ends the stream. Doing it twice is allowed.
    pub fn close(&self) {
        let remote = {
            let mut state = self.state.lock();
            if std::mem::replace(&mut state.is_closed, true) {
                return;
            }
            self.changed.notify_all();
            state.remote
        };
        if let Some(link) = self.link.upgrade() {
            link.forget(self.local);
            let _ = link.send(Command::Close, self.local, remote, &[]);
        }
    }

    /// Sends a block. Blocks of several threads do not mix.
    pub fn send(&self, mut data: &[u8]) -> io::Result<()> {
        let _whole = self.whole.lock();
        let link = self.link.upgrade().ok_or(io::ErrorKind::BrokenPipe)?;
        while !data.is_empty() {
            let (part, rest) = data.split_at(data.len().min(link.most_data()));
            let remote = {
                let mut state = self.state.lock();
                self.changed.wait_while(&mut state, |s| !s.may_send && !s.is_closed);
                if state.is_closed {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                state.may_send = false;
                state.remote
            };
            link.send(Command::Write, self.local, remote, part)?;
            data = rest;
        }
        Ok(())
    }
}

/// Reads what the other side sends.
#[derive(Clone)]
pub(crate) struct Reader(pub Arc<Stream>);

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let stream = &self.0;
        let (count, okay) = {
            let mut state = stream.state.lock();
            stream.changed.wait_while(&mut state, |s| s.inbox.is_empty() && !s.is_closed);
            let count = state.inbox.read(buf)?;
            if state.inbox.is_empty() {
                // A large file must not leave its largest buffer behind.
                state.inbox.shrink_to(4096);
            }
            let has_room = state.owes_okay && state.inbox.len() <= ROOM / 2 && !state.is_closed;
            state.owes_okay &= !has_room;
            (count, has_room.then_some(state.remote))
        };
        if let (Some(remote), Some(link)) = (okay, stream.link.upgrade()) {
            link.send(Command::Okay, stream.local, remote, &[])?;
        }
        Ok(count)
    }
}

/// Writes to the other side.
#[derive(Clone)]
pub(crate) struct Writer(pub Arc<Stream>);

impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.send(data)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream() -> Arc<Stream> {
        Arc::new(Stream {
            link: Weak::new(),
            local: 1,
            state: Mutex::default(),
            changed: Condvar::new(),
            whole: Mutex::default(),
        })
    }

    #[test]
    fn data_outlives_a_close() {
        let stream = stream();
        stream.on_okay(7);
        stream.on_data(b"all of it");
        stream.on_close();
        assert!(stream.is_accepted(Duration::ZERO));
        let mut text = String::new();
        Reader(stream).read_to_string(&mut text).unwrap();
        assert_eq!(text, "all of it");
    }

    #[test]
    fn a_refused_stream_is_not_accepted() {
        let stream = stream();
        stream.on_close();
        assert!(!stream.is_accepted(Duration::ZERO));
    }
}
