//! Waiting until an app has nothing to do.

use std::time::{Duration, Instant};

use bareapk_control::{Failure, FailureKind};

use super::Runtime;
use crate::natives::graphics::renderer;
use crate::natives::os::looper;
use crate::natives::view::clock;
use crate::screen;

/// How often the state is looked at. Shorter than a frame.
const STEP: Duration = Duration::from_millis(4);

impl Runtime {
    /// Returns when the main thread has slept, no frame was on its way and the screen has not changed for some time.
    pub(super) fn wait_for_idle(&self, quiet_ms: u64, timeout_ms: u64) -> Result<(), Failure> {
        let screen = screen::of(&self.vm);
        let start = Instant::now();
        let mut last_frame = None;
        loop {
            if self.session.has_ended() {
                return Err(Failure::new(FailureKind::Ended, "the session has ended"));
            }
            let asleep = looper::main(&self.vm).and_then(|main| main.asleep_since());
            // On a computer with much other work a frame can take longer than the time of quiet.
            let (is_awaited, draws) = (clock::is_awaited(&self.vm), renderer::is_busy(&self.vm));
            if is_awaited || draws {
                last_frame = Some(Instant::now());
            } else if let Some(asleep) = asleep {
                let others = [screen.last_change(), last_frame];
                let since = others.into_iter().flatten().fold(asleep, Instant::max);
                if since.elapsed() >= Duration::from_millis(quiet_ms) {
                    return Ok(());
                }
            }
            if start.elapsed() >= Duration::from_millis(timeout_ms) {
                let why = match asleep {
                    _ if draws => "a frame is being drawn",
                    _ if is_awaited => "the app waits for the next frame",
                    None => "the main thread works",
                    Some(_) => "the screen changes",
                };
                let text = format!("the app was not quiet for {quiet_ms} ms within {timeout_ms} ms: {why}");
                return Err(Failure::new(FailureKind::Timeout, text));
            }
            std::thread::sleep(STEP);
        }
    }
}
