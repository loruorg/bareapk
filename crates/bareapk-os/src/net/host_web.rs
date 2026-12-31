//! Sockets of the host for a program in a browser, which has none, see [`sockets`](super::sockets).

use std::io;
use std::sync::Arc;

use super::sockets::Socket;
use crate::Os;
use crate::errno::{Errno, Result};
use crate::wait::WaitQueue;

/// Nobody waits for sockets here.
pub(crate) enum Reactor {}

pub(crate) struct HostSocket {
    pub socket: Socket,
}

impl HostSocket {
    pub fn new(_: &Os, socket: Socket, _: Arc<WaitQueue>) -> Result<Arc<HostSocket>> {
        match socket {}
    }

    pub fn watch(&self, _: u32) {
        match self.socket {}
    }

    pub fn blocked(&self, _: u32) {
        match self.socket {}
    }

    pub fn poll(&self) -> u32 {
        match self.socket {}
    }

    pub fn at_end(&self) -> bool {
        match self.socket {}
    }

    pub fn receive(&self, _: &mut [u8], _: bool) -> io::Result<(usize, Option<std::net::SocketAddr>)> {
        match self.socket {}
    }
}

/// A call that is under way says so in different ways.
pub(crate) fn in_progress(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::WouldBlock
        || Errno::from(io::Error::from_raw_os_error(e.raw_os_error().unwrap_or(0))) == Errno::EINPROGRESS
}
