//! How much the session exchanges with other computers. The loopback network inside of the session does not count.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::Os;

/// Payload of a TCP packet on a usual network. The host does not tell the real number of packets.
const PACKET: usize = 1448;

#[derive(Default)]
pub(crate) struct Counters {
    received: AtomicU64,
    received_packets: AtomicU64,
    sent: AtomicU64,
    sent_packets: AtomicU64,
}

/// Bytes and packets since the start of the session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    pub received: u64,
    pub received_packets: u64,
    pub sent: u64,
    pub sent_packets: u64,
}

impl Counters {
    pub fn count_received(&self, bytes: usize) {
        self.received.fetch_add(bytes as u64, Relaxed);
        self.received_packets.fetch_add(bytes.div_ceil(PACKET) as u64, Relaxed);
    }

    pub fn count_sent(&self, bytes: usize) {
        self.sent.fetch_add(bytes as u64, Relaxed);
        self.sent_packets.fetch_add(bytes.div_ceil(PACKET) as u64, Relaxed);
    }
}

impl Os {
    pub fn traffic(&self) -> Traffic {
        let counters = &self.net.traffic;
        Traffic {
            received: counters.received.load(Relaxed),
            received_packets: counters.received_packets.load(Relaxed),
            sent: counters.sent.load(Relaxed),
            sent_packets: counters.sent_packets.load(Relaxed),
        }
    }
}
