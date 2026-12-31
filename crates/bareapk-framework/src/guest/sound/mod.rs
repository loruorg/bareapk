//! Sound for machine code: `libaaudio` and `libOpenSLES`, over the mixer that the Java classes use too.

pub(super) mod aaudio;
pub(super) mod opensl;

use std::sync::Arc;

use bareapk_media::pcm::places_for;

use super::worker::Busy;
use super::{Answer, Function, Guest, Library, addresses, long};

/// The places of the channels for a mask in the order that both libraries have. A mask that does not fit is not used.
fn places(channels: usize, mask: u32) -> u32 {
    match channels {
        // One channel is on both sides, wherever it says that it is.
        n if n > 1 && mask.count_ones() as usize == n => mask,
        n => places_for(n),
    }
}

/// Bytes of silence.
fn silence(bytes: usize, sample: bareapk_media::pcm::Sample) -> Vec<u8> {
    // Samples of one byte have their middle at 128.
    vec![if sample == bareapk_media::pcm::Sample::U8 { 128 } else { 0 }; bytes]
}

/// The mixer of the session.
fn mixer(g: &Guest) -> Option<Arc<crate::natives::media::Sound>> {
    Some(crate::natives::media::mixer(&*g.vm()?))
}

/// A thread that calls the app for sound has the priority that it has on a phone.
fn urgent(t: &bareapk_native::Thread) {
    // The thread knows itself.
    let _ = t.os().setpriority(0, bareapk_os::priority::SOUND);
}
