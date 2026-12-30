//! What the microphone of the computer hears, for programs that ask for it when they have time.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::device::{self, Device, Hear, NoDevice};
use crate::mixer::Frame;

/// Opens a microphone.
type Open = fn(u32, Hear) -> Result<Box<dyn Device>, NoDevice>;

/// Time between two looks at the device.
const LOOK: Duration = Duration::from_millis(500);
/// Time between two tries to open one.
const AGAIN: Duration = Duration::from_secs(2);
/// Time between two parts of the silence that takes its place.
const PART: Duration = Duration::from_millis(10);

struct Heard {
    /// The last frames, at most as many as there is room for.
    frames: VecDeque<Frame>,
    room: usize,
    /// All frames since the start.
    total: u64,
    over: bool,
}

#[derive(Debug)]
struct Shared {
    heard: Mutex<Heard>,
    changed: Condvar,
}

impl std::fmt::Debug for Heard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Heard").field("total", &self.total).finish_non_exhaustive()
    }
}

impl Shared {
    fn hear(&self, frames: impl ExactSizeIterator<Item = Frame>) {
        let mut h = self.heard.lock();
        h.total += frames.len() as u64;
        h.frames.extend(frames);
        // What nobody takes is lost, the oldest first.
        let lost = h.frames.len().saturating_sub(h.room);
        h.frames.drain(..lost);
    }
}

/// Listens as long as it exists. A computer without a microphone hears silence at the same speed, until it gets one.
#[derive(Debug)]
pub struct Ear(Arc<Shared>);

impl Ear {
    /// `room` is the number of frames that can wait. `fail` hears why there is no microphone.
    pub fn new(rate: u32, room: usize, fail: impl FnMut(NoDevice) + Send + 'static) -> std::io::Result<Ear> {
        Ear::over(device::listen, rate, room, fail)
    }

    fn over(
        open: Open,
        rate: u32,
        room: usize,
        fail: impl FnMut(NoDevice) + Send + 'static,
    ) -> std::io::Result<Ear> {
        let heard = Heard { frames: VecDeque::new(), room, total: 0, over: false };
        let shared = Arc::new(Shared { heard: Mutex::new(heard), changed: Condvar::new() });
        let own = shared.clone();
        std::thread::Builder::new()
            .name("microphone".into())
            .spawn(move || listen(&own, open, rate, fail))?;
        Ok(Ear(shared))
    }

    /// Frames since the start, also those that nobody took.
    pub fn total(&self) -> u64 {
        self.0.heard.lock().total
    }

    /// Takes up to `count` of the frames that wait.
    pub fn take(&self, count: usize) -> Vec<Frame> {
        let mut h = self.0.heard.lock();
        let count = count.min(h.frames.len());
        h.frames.drain(..count).collect()
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        self.0.heard.lock().over = true;
        self.0.changed.notify_all();
    }
}

/// The thread that owns the device, because opening one can take seconds.
fn listen(shared: &Arc<Shared>, open: Open, rate: u32, mut fail: impl FnMut(NoDevice)) {
    let mut device: Option<Box<dyn Device>> = None;
    let mut tried: Option<Instant> = None;
    let mut told = None;
    // Since when silence takes the place of the device, and how much of it there was.
    let (mut since, mut silent) = (Instant::now(), 0);
    loop {
        if device.as_ref().is_some_and(|d| d.is_lost()) {
            device = None;
            (since, silent) = (Instant::now(), 0);
        }
        if device.is_none() && tried.is_none_or(|t| t.elapsed() >= AGAIN) {
            let own = shared.clone();
            match open(rate, Box::new(move |frames| own.hear(frames.iter().copied()))) {
                Ok(d) => (device, told) = (Some(d), None),
                Err(e) => {
                    if told.as_ref() != Some(&e) {
                        fail(e.clone());
                        told = Some(e);
                    }
                }
            }
            tried = Some(Instant::now());
        }
        if device.is_none() {
            let due = (since.elapsed().as_secs_f64() * f64::from(rate)) as usize;
            // The rest of a long wait does not fit anyway.
            shared.hear(std::iter::repeat_n([0.0; 2], due - silent));
            silent = due;
        }
        let mut heard = shared.heard.lock();
        if !heard.over {
            shared.changed.wait_for(&mut heard, if device.is_some() { LOOK } else { PART });
        }
        if heard.over {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fake;

    impl Device for Fake {
        fn is_lost(&self) -> bool {
            false
        }
    }

    fn wait_for(ear: &Ear, total: u64) {
        let end = Instant::now() + Duration::from_secs(10);
        while ear.total() < total {
            assert!(Instant::now() < end, "only {} frames came", ear.total());
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_newest_sound_waits() {
        let open: Open = |rate, mut hear| {
            let frames: Vec<Frame> = (0..rate).map(|n| [n as f32, -(n as f32)]).collect();
            hear(&frames[..60]);
            hear(&frames[60..]);
            Ok(Box::new(Fake))
        };
        let ear = Ear::over(open, 100, 50, |e| panic!("{e}")).unwrap();
        wait_for(&ear, 100);
        assert_eq!(ear.take(2), [[50.0, -50.0], [51.0, -51.0]]);
        let rest = ear.take(1000);
        assert_eq!((rest.len(), rest[47], ear.total()), (48, [99.0, -99.0], 100));
    }

    #[test]
    fn silence_takes_the_place_of_a_microphone() {
        static FAILED: AtomicUsize = AtomicUsize::new(0);
        let open: Open = |_, _| Err(NoDevice("a test".into()));
        let start = Instant::now();
        let ear = Ear::over(open, 8000, 8000, |_| _ = FAILED.fetch_add(1, Ordering::Relaxed)).unwrap();
        wait_for(&ear, 400);
        assert!(start.elapsed() >= Duration::from_millis(50), "silence is as slow as sound");
        assert!(ear.take(400).iter().all(|f| *f == [0.0; 2]));
        assert_eq!(FAILED.load(Ordering::Relaxed), 1);
    }
}
