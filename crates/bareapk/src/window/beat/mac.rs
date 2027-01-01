//! The refreshes of a Mac's screen.

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use bareapk_control::Beat;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{CVDisplayLink, CVOptionFlags, CVReturn, CVTimeStamp};

/// After this time the clocks of the host and of its screen can differ too much.
const FRESH: Duration = Duration::from_secs(5);
/// Refreshes after which the time is known well enough.
const ENOUGH: u32 = 4;

#[derive(Default)]
struct Reading {
    /// Time of the last refresh that was heard, and the time between two.
    last: Option<(Instant, Duration)>,
    heard: u32,
    runs: bool,
}

type Shared = Mutex<Reading>;

/// Listens to the refreshes of the screen for a moment, and counts on from there. A thread that wakes for each one
/// would cost more than it gives.
#[derive(Default)]
pub struct Beats {
    /// Made for the first frame, because it takes some time.
    link: OnceLock<Option<CFRetained<CVDisplayLink>>>,
    reading: Arc<Shared>,
}

// SAFETY: the functions of a display link have locks of their own and can be called from each thread.
unsafe impl Send for Beats {}
// SAFETY: as above.
unsafe impl Sync for Beats {}

fn lock(shared: &Shared) -> MutexGuard<'_, Reading> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The system calls this for each refresh, on a thread of its own.
unsafe extern "C-unwind" fn heard(
    _: NonNull<CVDisplayLink>,
    now: NonNull<CVTimeStamp>,
    _: NonNull<CVTimeStamp>,
    _: CVOptionFlags,
    _: NonNull<CVOptionFlags>,
    shared: *mut c_void,
) -> CVReturn {
    // SAFETY: the time lives during the call. The pointer came from the `Arc` in `Beats`, which stops the link before it
    // goes away.
    let (now, shared) = unsafe { (now.as_ref(), &*shared.cast::<Shared>()) };
    if now.videoTimeScale > 0 && now.videoRefreshPeriod > 0 {
        let nanos = i128::from(now.videoRefreshPeriod) * 1_000_000_000 / i128::from(now.videoTimeScale);
        let mut reading = lock(shared);
        reading.last = Some((Instant::now(), Duration::from_nanos(nanos as u64)));
        reading.heard += 1;
    }
    0
}

impl Beats {
    fn link(&self) -> Option<&CVDisplayLink> {
        let make = || {
            let mut link = std::ptr::null_mut();
            // SAFETY: `link` is a valid place for the answer.
            let link = unsafe {
                let failed = CVDisplayLink::create_with_active_cg_displays(NonNull::from(&mut link));
                NonNull::new(link).filter(|_| failed == 0).map(|link| CFRetained::from_raw(link))
            }?;
            // SAFETY: the function has the right type, and `Drop` stops the link before the reading goes away.
            unsafe { link.set_output_callback(Some(heard), Arc::as_ptr(&self.reading).cast_mut().cast()) };
            Some(link)
        };
        self.link.get_or_init(make).as_deref()
    }
}

impl super::Refreshes for Beats {
    /// None until the first ones have been heard.
    fn next(&self) -> Option<Beat> {
        let link = self.link()?;
        let (last, stop, start) = {
            let mut reading = lock(&self.reading);
            let old = reading.last.is_none_or(|(at, _)| at.elapsed() > FRESH);
            let stop = reading.runs && reading.heard >= ENOUGH;
            let start = !reading.runs && old;
            if start {
                reading.heard = 0;
            }
            reading.runs = (reading.runs || start) && !stop;
            (reading.last, stop, start)
        };
        // The link waits for its own thread here, so the reading must not be locked.
        if start {
            link.start();
        } else if stop {
            link.stop();
        }
        let (at, interval) = last?;
        super::next(at.elapsed().as_nanos() as i64, interval.as_nanos() as i64)
    }

    fn rest(&self) {
        let runs = std::mem::take(&mut lock(&self.reading).runs);
        if let Some(Some(link)) = self.link.get().filter(|_| runs) {
            link.stop();
        }
    }
}

impl Drop for Beats {
    fn drop(&mut self) {
        if let Some(Some(link)) = self.link.get() {
            link.stop();
        }
    }
}
