//! The network inside of the device. Apps have servers of their own there, and a browser of the computer has another
//! `localhost`. So the browser sends everything for this name to one port of the embedder, which knows the way.

use std::sync::Arc;

use super::Host;
use crate::url::{host_and_port, is_loopback, scheme};

/// The way to the ports of the device.
pub trait Loopback: Send + Sync {
    /// A port of this computer. What arrives there is for the port of the device that the `Host` line of the request names.
    /// None if there is no such way.
    fn relay(&self) -> Option<u16>;

    /// Whether something in the device listens on a port. After `is_secure`, the next connection without a `Host` line that
    /// can be read is for this port.
    fn is_open(&self, port: u16, is_secure: bool) -> bool;
}

/// Rules for the names that mean the device itself.
pub(super) fn rules(relay: u16) -> impl Iterator<Item = String> {
    ["localhost", "*.localhost", "127.0.0.1", "[::1]"]
        .into_iter()
        .map(move |name| format!("MAP {name} 127.0.0.1:{relay}"))
}

impl Host {
    /// Lets pages reach the ports of the device. It counts when the browser starts the next time.
    pub fn set_loopback(&self, way: Arc<dyn Loopback>) {
        *self.loopback.lock() = Some(way);
    }

    /// Whether nothing listens at an address of the device itself.
    pub(super) fn is_refused(&self, url: &str) -> bool {
        let Some(way) = self.loopback.lock().clone() else { return false };
        let is_secure = matches!(scheme(url).as_deref(), Some("https" | "wss"));
        host_and_port(url).is_some_and(|(host, port)| is_loopback(host) && !way.is_open(port, is_secure))
    }
}
