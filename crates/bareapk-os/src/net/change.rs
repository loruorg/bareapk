//! What happens to open connections when the network of the session changes. A phone ends them all: each one belongs to the
//! network that it began in.

use std::net::Shutdown;
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::Mutex;

use super::inet::{Link, Outside};
use crate::errno::Errno;
use crate::wait::WaitQueue;

type Known = (Weak<Mutex<Outside>>, Weak<WaitQueue>);

/// The sockets that have something to do with the network of the host.
#[derive(Default)]
pub(crate) struct Outsides(Mutex<Vec<Known>>);

impl Outsides {
    /// Adds a socket before anything of it leaves the session.
    pub fn add(&self, outside: &Arc<Mutex<Outside>>, queue: &Arc<WaitQueue>) {
        let mut all = self.0.lock();
        all.retain(|(known, _)| known.strong_count() > 0);
        if !all.iter().any(|(known, _)| std::ptr::eq(known.as_ptr(), Arc::as_ptr(outside))) {
            all.push((Arc::downgrade(outside), Arc::downgrade(queue)));
        }
    }

    /// Cuts all connections. The app hears of it as on a phone.
    pub fn cut(&self) {
        for (outside, queue) in std::mem::take(&mut *self.0.lock()) {
            if let Some(outside) = outside.upgrade() {
                outside.lock().cut();
            }
            if let Some(queue) = queue.upgrade() {
                queue.notify();
            }
        }
    }
}

impl Outside {
    fn cut(&mut self) {
        match &self.link {
            // A server of the session goes on. Its connections are links of their own.
            Link::None | Link::Door(_) => return,
            Link::Working => {}
            Link::Host(host) if self.is_stream => {
                // What the system has not sent yet must not leave either. A socket that is about to connect has nothing to end.
                let _ = host.socket.set_linger(Some(Duration::ZERO));
                let _ = host.socket.shutdown(Shutdown::Both);
            }
            Link::Host(_) => {}
        }
        self.link = Link::None;
        // The thread that talks to a proxy sees that its work is for nobody.
        self.turn += 1;
        if self.is_stream || self.remote.is_some() {
            self.error = Some(Errno::ECONNABORTED);
            self.is_cut = true;
        }
    }
}
