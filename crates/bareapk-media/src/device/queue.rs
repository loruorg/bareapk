//! Sound on its way to a loudspeaker whose thread must not wait for anybody. One thread puts it here, and another one takes it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::mixer::Frame;

/// Sound that waits here, in milliseconds: at first, and at most, when the thread that puts it was late.
const WAITS: (u32, u32) = (20, 80);
/// Frames that have a place here.
const PLACES: usize = 8192;

pub struct Queue {
    /// Both sides of a frame, as the bits of two floats.
    frames: Box<[AtomicU64; PLACES]>,
    /// Frames since the start. Their place is the rest of a division.
    put: AtomicUsize,
    taken: AtomicUsize,
    /// Frames that wait here when the thread that puts them is on time.
    goal: AtomicUsize,
    most: usize,
    gaps: Arc<AtomicU32>,
}

fn pack(f: Frame) -> u64 {
    u64::from(f[0].to_bits()) << 32 | u64::from(f[1].to_bits())
}

fn unpack(v: u64) -> Frame {
    [f32::from_bits((v >> 32) as u32), f32::from_bits(v as u32)]
}

impl Queue {
    /// `gaps` counts how often a loudspeaker found too little here.
    pub fn new(rate: u32, gaps: Arc<AtomicU32>) -> Queue {
        let frames = |ms: u32| ((u64::from(rate) * u64::from(ms) / 1000) as usize).clamp(1, PLACES);
        Queue {
            frames: Box::new([const { AtomicU64::new(0) }; PLACES]),
            put: AtomicUsize::new(0),
            taken: AtomicUsize::new(0),
            goal: AtomicUsize::new(frames(WAITS.0)),
            most: frames(WAITS.1),
            gaps,
        }
    }

    /// Frames that should come now.
    pub fn missing(&self) -> usize {
        let ready = self.put.load(Ordering::Relaxed) - self.taken.load(Ordering::Acquire);
        self.goal.load(Ordering::Relaxed).saturating_sub(ready)
    }

    /// Adds at most as many as are missing.
    pub fn put(&self, frames: &[Frame]) {
        let at = self.put.load(Ordering::Relaxed);
        for (n, frame) in frames.iter().enumerate() {
            self.frames[(at + n) % PLACES].store(pack(*frame), Ordering::Relaxed);
        }
        self.put.store(at + frames.len(), Ordering::Release);
    }

    /// Takes the next frames, and silence when there are too few.
    pub fn take(&self, out: &mut [Frame]) {
        let at = self.taken.load(Ordering::Relaxed);
        let count = (self.put.load(Ordering::Acquire) - at).min(out.len());
        for (n, frame) in out[..count].iter_mut().enumerate() {
            *frame = unpack(self.frames[(at + n) % PLACES].load(Ordering::Relaxed));
        }
        out[count..].fill([0.0; 2]);
        self.taken.store(at + count, Ordering::Release);
        let mut goal = self.goal.load(Ordering::Relaxed);
        if count < out.len() {
            self.gaps.fetch_add(1, Ordering::Relaxed);
        }
        // What is left is less than half of a turn, so this was nearly a gap.
        if self.put.load(Ordering::Relaxed) - (at + count) < out.len() / 2 {
            goal = (2 * goal).min(self.most);
        }
        // Some loudspeakers take much at once. The next turn must be here when they take one.
        self.goal.store(goal.max(2 * out.len()).min(PLACES), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(q: &Queue, next: &mut f32) -> usize {
        let count = q.missing();
        let frames: Vec<Frame> = (0..count).map(|n| [*next + n as f32, -1.0]).collect();
        *next += count as f32;
        q.put(&frames);
        count
    }

    #[test]
    fn a_late_thread_makes_the_queue_longer() {
        let gaps = Arc::new(AtomicU32::new(0));
        let (q, mut next, mut out) = (Queue::new(48_000, gaps.clone()), 0.0, [[0.0; 2]; 480]);
        assert_eq!(fill(&q, &mut next), 960);
        // The second turn finds its sound, but it was the last.
        q.take(&mut out);
        q.take(&mut out);
        assert_eq!((gaps.load(Ordering::Relaxed), fill(&q, &mut next)), (0, 1920));
        for _ in 0..3 {
            while q.missing() < q.goal.load(Ordering::Relaxed) {
                q.take(&mut out);
                assert_eq!(out[479][1], -1.0);
            }
            q.take(&mut out);
            assert_eq!(out, [[0.0; 2]; 480]);
            assert_eq!(fill(&q, &mut next), 3840);
        }
        assert_eq!(gaps.load(Ordering::Relaxed), 3);
        // Nothing is lost, also not at the end of the memory.
        let mut expected = next - 3840.0;
        for _ in 0..60 {
            q.take(&mut out);
            assert!(out.iter().enumerate().all(|(n, f)| *f == [expected + n as f32, -1.0]));
            expected += 480.0;
            assert_eq!(fill(&q, &mut next), 480);
        }
        // A loudspeaker that takes 50 ms at once needs 100 ms.
        q.take(&mut [[0.0; 2]; 2400]);
        assert_eq!(fill(&q, &mut next), 3360);
    }
}
