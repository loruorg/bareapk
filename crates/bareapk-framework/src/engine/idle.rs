//! Waiting until an app has nothing to do.

use std::time::{Duration, Instant};

use bareapk_control::{Failure, FailureKind};

use super::Runtime;
use crate::natives::os::looper;
use crate::screen;

/// How often the state is looked at. Shorter than a frame.
const STEP: Duration = Duration::from_millis(4);

impl Runtime {
    /// Returns when the main thread has slept and the screen has not changed for some time.
    pub(super) fn wait_for_idle(&self, quiet_ms: u64, timeout_ms: u64) -> Result<(), Failure> {
        let screen = screen::of(&self.vm);
        let start = Instant::now();
        loop {
            if self.session.has_ended() {
                return Err(Failure::new(FailureKind::Ended, "the session has ended"));
            }
            let asleep = looper::main(&self.vm).and_then(|main| main.asleep_since());
            if let Some(asleep) = asleep {
                let since = screen.last_change().map_or(asleep, |change| change.max(asleep));
                if since.elapsed() >= Duration::from_millis(quiet_ms) {
                    return Ok(());
                }
            }
            if start.elapsed() >= Duration::from_millis(timeout_ms) {
                let text = format!("the app was not quiet for {quiet_ms} ms within {timeout_ms} ms");
                return Err(Failure::new(FailureKind::Timeout, text));
            }
            std::thread::sleep(STEP);
        }
    }
}
