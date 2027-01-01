//! What a mixer plays, for somebody who records it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::{Frame, RATE};

/// Frames that can wait. When nobody takes them, the oldest are lost.
const ROOM: usize = RATE as usize / 5;
/// A sound begins when so many frames wait, because they come in blocks and not at an exact time.
const BEGIN: usize = RATE as usize / 50;

struct Inner {
    frames: VecDeque<Frame>,
    /// The sound has begun, and no frame was missing since then.
    flows: bool,
}

struct Shared(Mutex<Inner>);

/// Gets all sound of a mixer as long as it exists. The loudspeaker is silent meanwhile, as that of a phone whose sound goes to another
/// device.
pub struct Tap(Arc<Shared>);

impl Tap {
    /// Adds the next frames to these. Where there are none yet, it is silent.
    pub fn add_to(&self, out: &mut [Frame]) {
        let mut inner = self.0.0.lock();
        if !inner.flows && inner.frames.len() < BEGIN {
            return;
        }
        let count = out.len().min(inner.frames.len());
        inner.flows = count == out.len();
        for (to, from) in out.iter_mut().zip(inner.frames.drain(..count)) {
            *to = [to[0] + from[0], to[1] + from[1]];
        }
    }
}

/// All taps of a mixer.
#[derive(Default)]
pub(super) struct Taps {
    all: Mutex<Vec<Weak<Shared>>>,
    /// Somebody may have one. The thread of a loudspeaker takes no lock without need.
    any: AtomicBool,
}

impl Taps {
    pub fn add(&self) -> Tap {
        // The thread of a loudspeaker must not wait for the allocator, so the memory is there from the start.
        let inner = Inner { frames: VecDeque::with_capacity(ROOM), flows: false };
        let new = Arc::new(Shared(Mutex::new(inner)));
        let mut all = self.all.lock();
        all.push(Arc::downgrade(&new));
        self.any.store(true, Ordering::Release);
        Tap(new)
    }

    /// If somebody listens.
    pub fn listen(&self) -> bool {
        if !self.any.load(Ordering::Acquire) {
            return false;
        }
        let mut all = self.all.lock();
        all.retain(|tap| tap.strong_count() > 0);
        self.any.store(!all.is_empty(), Ordering::Release);
        !all.is_empty()
    }

    pub fn give(&self, frames: &[Frame]) {
        let frames = &frames[frames.len().saturating_sub(ROOM)..];
        for tap in self.all.lock().iter().filter_map(Weak::upgrade) {
            let mut inner = tap.0.lock();
            let lost = (inner.frames.len() + frames.len()).saturating_sub(ROOM);
            inner.frames.drain(..lost);
            inner.frames.extend(frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: Frame = [0.25, -0.5];

    #[test]
    fn a_sound_begins_with_a_store_and_goes_on_without_gaps() {
        let taps = Taps::default();
        assert!(!taps.listen());
        let tap = taps.add();
        assert!(taps.listen());
        let take = |count: usize| {
            let mut out = vec![[0.0; 2]; count];
            tap.add_to(&mut out);
            out.iter().filter(|frame| **frame == ONE).count()
        };
        taps.give(&[ONE; BEGIN / 2]);
        assert_eq!(take(10), 0);
        taps.give(&[ONE; BEGIN / 2]);
        assert_eq!((take(BEGIN - 10), take(5)), (BEGIN - 10, 5));
        // The store is empty, so it begins again.
        assert_eq!(take(20), 5);
        taps.give(&[ONE; BEGIN - 1]);
        assert_eq!(take(10), 0);
        // What nobody takes does not wait for ever.
        taps.give(&[ONE; ROOM * 3]);
        assert_eq!((take(ROOM * 2), take(1)), (ROOM, 0));
        drop(tap);
        assert!(!taps.listen());
    }

    #[test]
    fn two_sounds_are_added() {
        let (first, second) = (Taps::default(), Taps::default());
        let both = [first.add(), second.add()];
        first.give(&[ONE; BEGIN]);
        second.give(&[ONE; BEGIN]);
        let mut out = [[0.0; 2]; 100];
        both.iter().for_each(|tap| tap.add_to(&mut out));
        assert_eq!(out, [[0.5, -1.0]; 100]);
    }
}
