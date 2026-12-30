//! When the screen of the host shows its next picture. Frames that begin then are never early or late by a changing part of
//! a frame, which a person would see as uneven movement.

use bareapk_control::Beat;

#[cfg(target_os = "macos")]
pub use mac::Beats;

#[cfg(not(target_os = "macos"))]
pub struct Beats;

#[cfg(not(target_os = "macos"))]
impl Beats {
    pub fn new() -> Self {
        Self
    }

    /// The next refresh. None when the host does not say it, and then the app has a clock of its own.
    pub fn next(&self) -> Option<Beat> {
        #[cfg(windows)]
        return windows();
        #[cfg(not(windows))]
        None
    }

    pub fn rest(&self) {}
}

/// Asks the compositor of the desktop, which knows the time of its last refresh.
#[cfg(windows)]
fn windows() -> Option<Beat> {
    use windows_sys::Win32::{
        Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo},
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    };

    let mut info = DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    let (mut now, mut second) = (0, 0);
    // SAFETY: all three get a valid place for their answer, and the size of the structure is set.
    let answered = unsafe {
        DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut info) >= 0
            && QueryPerformanceCounter(&mut now) != 0
            && QueryPerformanceFrequency(&mut second) != 0
    };
    // Copies, because the fields are not aligned.
    let (last, period) = (info.qpcVBlank, info.qpcRefreshPeriod);
    let nanos = |ticks: i64| (i128::from(ticks) * 1_000_000_000 / i128::from(second.max(1))) as i64;
    (answered && period > 0).then(|| next(nanos(now) - nanos(last as i64), nanos(period as i64)))?
}

/// The next refresh when the last one is `ago` nanoseconds old, or still to come.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn next(ago: i64, interval: i64) -> Option<Beat> {
    use std::time::Duration;
    // Screens have between 20 and 1000 refreshes each second. Anything else is a wrong answer.
    if !(1_000_000..=50_000_000).contains(&interval) {
        return None;
    }
    let until = interval - ago.rem_euclid(interval);
    Some(Beat { until: Duration::from_nanos(until as u64), interval: Duration::from_nanos(interval as u64) })
}

// The calls that replace these need macOS 14 and a run loop on the thread that listens.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
mod mac {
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
        pub fn new() -> Self {
            Self::default()
        }

        fn link(&self) -> Option<&CVDisplayLink> {
            let make = || {
                let mut link = std::ptr::null_mut();
                // SAFETY: `link` is a valid place for the answer.
                let link = unsafe {
                    let failed = CVDisplayLink::create_with_active_cg_displays(NonNull::from(&mut link));
                    NonNull::new(link).filter(|_| failed == 0).map(|link| CFRetained::from_raw(link))
                }?;
                // SAFETY: the function has the right type, and `Drop` stops the link before the reading goes away.
                unsafe {
                    link.set_output_callback(Some(heard), Arc::as_ptr(&self.reading).cast_mut().cast())
                };
                Some(link)
            };
            self.link.get_or_init(make).as_deref()
        }

        /// The next refresh. None until the first ones have been heard.
        pub fn next(&self) -> Option<Beat> {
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

        /// No frames come for a while.
        pub fn rest(&self) {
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
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_next_beat_is_on_the_grid() {
        const MS: i64 = 1_000_000;
        let until = |ago| next(ago, 10 * MS).map(|b| b.until);
        assert_eq!(until(3 * MS), Some(Duration::from_millis(7)));
        assert_eq!(until(0), Some(Duration::from_millis(10)));
        assert_eq!(until(43 * MS), Some(Duration::from_millis(7)));
        assert_eq!(until(-2 * MS), Some(Duration::from_millis(2)));
        assert_eq!((next(0, 0), next(0, -5), next(0, 1000 * MS)), (None, None, None));
    }

    #[test]
    fn a_host_answers_or_says_nothing() {
        let beats = Beats::new();
        for _ in 0..20 {
            if let Some(beat) = beats.next() {
                assert!(beat.until <= beat.interval);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        beats.rest();
    }
}
