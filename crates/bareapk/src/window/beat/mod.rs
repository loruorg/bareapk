//! When the screen of the host shows its next picture. Frames that begin then are never early or late by a changing part of
//! a frame, which a person would see as uneven movement.

// The calls that replace these need macOS 14 and a run loop on the thread that listens.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
mod mac;
#[cfg(not(any(target_os = "macos", windows)))]
mod unix;

use std::sync::Arc;

use bareapk_control::Beat;
use winit::window::Window;

#[cfg(target_os = "macos")]
pub use mac::Beats;
#[cfg(not(any(target_os = "macos", windows)))]
pub use unix::Beats;
#[cfg(windows)]
pub use windows::Beats;

/// How a host says when its screen refreshes.
pub trait Refreshes {
    /// Takes the window whose screen counts, and the refreshes in a second as the monitor says them. This runs on the thread of
    /// the window.
    fn follow(&self, window: &Arc<Window>, rate: f32) {
        let _ = (window, rate);
    }

    /// The window goes away.
    fn leave(&self) {}

    /// The window gets a new picture right after this.
    fn picture(&self) {}

    /// The next refresh. None when the host does not say it, and then the app has a clock of its own.
    fn next(&self) -> Option<Beat>;

    /// No frames come for a while.
    fn rest(&self) {}
}

/// Asks the compositor of the desktop, which knows the time of its last refresh.
#[cfg(windows)]
mod windows {
    use bareapk_control::Beat;
    use windows_sys::Win32::{
        Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo},
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    };

    #[derive(Default)]
    pub struct Beats {}

    impl super::Refreshes for Beats {
        fn next(&self) -> Option<Beat> {
            let mut info =
                DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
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
            (answered && period > 0)
                .then(|| super::next(nanos(now) - nanos(last as i64), nanos(period as i64)))?
        }
    }
}

/// The next refresh when the last one is `ago` nanoseconds old, or still to come.
fn next(ago: i64, interval: i64) -> Option<Beat> {
    use std::time::Duration;
    // Screens have between 20 and 1000 refreshes each second. Anything else is a wrong answer.
    if !(1_000_000..=50_000_000).contains(&interval) {
        return None;
    }
    let until = interval - ago.rem_euclid(interval);
    Some(Beat { until: Duration::from_nanos(until as u64), interval: Duration::from_nanos(interval as u64) })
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
        let beats = Beats::default();
        for _ in 0..20 {
            if let Some(beat) = beats.next() {
                assert!(beat.until <= beat.interval);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        beats.rest();
    }
}
