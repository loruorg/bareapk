//! The way from the mixer to the loudspeaker. A sound server may not answer, or it may stop in the middle, and the app goes on then
//! as if there was no loudspeaker.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use super::{RATE, Shared};
use crate::device::{Care, Device, Fill, NoDevice};
use crate::mixer::Frame;

/// Opens a loudspeaker.
pub type Open = fn(u32, Fill, Care) -> Result<Box<dyn Device>, NoDevice>;
type Coming = Receiver<Result<Box<dyn Device>, NoDevice>>;

/// The sound waits so long for a loudspeaker that opens.
const PATIENCE: Duration = Duration::from_millis(300);
/// Time between two tries to open one.
const AGAIN: Duration = Duration::from_secs(2);
/// One that has asked for nothing in this time stands still. The app goes on without it, and it may ask again at any moment: its
/// thread can wait for a busy disk.
const STILL: Duration = Duration::from_secs(1);
/// After this time it does not come back.
const GONE: Duration = Duration::from_secs(10);

pub struct Speaker {
    device: Option<Box<dyn Device>>,
    coming: Option<Coming>,
    next_try: Instant,
    /// How often the device has asked for sound, what is known of that, and since when.
    asked: Arc<AtomicU64>,
    known: (u64, Instant),
}

impl Speaker {
    pub fn new() -> Speaker {
        let now = Instant::now();
        Speaker { device: None, coming: None, next_try: now, asked: Arc::default(), known: (0, now) }
    }

    /// True when a loudspeaker asks for the sound by itself. Opens one when there is none.
    pub fn asks(&mut self, mixer: &Arc<Shared>) -> bool {
        if let Some(device) = &self.device {
            let asked = self.asked.load(Ordering::Relaxed);
            if asked != self.known.0 {
                self.known = (asked, Instant::now());
            }
            let quiet = self.known.1.elapsed();
            if quiet < STILL && !device.is_lost() {
                return true;
            }
            // A server that stands still does not say whether the device is lost, so nobody asks it.
            if (STILL..GONE).contains(&quiet) {
                return false;
            }
            self.device = None;
        }
        let mut patience = Duration::ZERO;
        if self.coming.is_none() {
            if Instant::now() < self.next_try {
                return false;
            }
            self.coming = self.start(mixer);
            patience = PATIENCE;
        }
        let answer = self.coming.as_ref().map(|c| c.recv_timeout(patience));
        if matches!(answer, Some(Err(RecvTimeoutError::Timeout))) {
            return false;
        }
        self.coming = None;
        self.next_try = Instant::now() + AGAIN;
        if let Some(Ok(Ok(device))) = answer {
            self.device = Some(device);
            self.known = (self.asked.load(Ordering::Relaxed), Instant::now());
        }
        self.device.is_some()
    }

    fn start(&self, mixer: &Arc<Shared>) -> Option<Coming> {
        let (tell, coming) = channel();
        let (own, asked, mut tracks) = (mixer.clone(), self.asked.clone(), Vec::new());
        let care = Care { prepare: mixer.host.prepare, gaps: mixer.gaps.speaker.clone() };
        let open = mixer.open;
        let fill = Box::new(move |out: &mut [Frame]| {
            asked.fetch_add(1, Ordering::Relaxed);
            own.render(out, true, &mut tracks);
        });
        // Nobody may want it any more when it is there, and then it is closed again.
        let run = move || drop(tell.send(open(RATE, fill, care)));
        std::thread::Builder::new().name("open speaker".into()).spawn(run).ok()?;
        Some(coming)
    }
}
