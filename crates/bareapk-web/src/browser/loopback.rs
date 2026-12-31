//! The network inside of the device. Apps have servers of their own there, and a browser of the computer has another
//! `localhost`. The browser sends everything to `relay.rs`, and that gives what is for this name to the embedder.

use std::io;
use std::sync::Arc;

use super::Host;
use crate::url::{host_and_port, is_loopback};

/// The way to the ports of the device.
pub trait Loopback: Send + Sync {
    /// Opens a connection to a port of the device. None if nothing listens there.
    fn connect(&self, port: u16) -> Option<Arc<dyn Stream>>;

    /// Whether something in the device listens on a port.
    fn is_open(&self, port: u16) -> bool;
}

/// A connection. Two threads use it at the same time, one for each direction.
pub trait Stream: Send + Sync {
    /// Waits for bytes. 0 at the end.
    fn read(&self, into: &mut [u8]) -> io::Result<usize>;
    fn write(&self, data: &[u8]) -> io::Result<usize>;
    /// Ends both directions, also for a thread that waits in [`read`](Self::read).
    fn end(&self);
}

impl Host {
    /// Lets pages reach the ports of the device.
    pub fn set_loopback(&self, way: Arc<dyn Loopback>) {
        self.relay.set_device(way);
    }

    /// Whether nothing listens at an address of the device itself.
    pub(super) fn is_refused(&self, url: &str) -> bool {
        let Some(way) = self.relay.device() else { return false };
        host_and_port(url).is_some_and(|(host, port)| is_loopback(host) && !way.is_open(port))
    }
}
