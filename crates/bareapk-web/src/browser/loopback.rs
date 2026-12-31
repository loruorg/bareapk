//! The network inside of the device. Apps have servers of their own there, and a browser of the computer has another
//! `localhost`. The browser sends everything to `relay.rs`, and that gives what is for this name to the embedder.

use std::sync::Arc;

use super::{Host, Loopback};
use crate::url::{host_and_port, is_loopback};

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
