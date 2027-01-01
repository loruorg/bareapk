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

/// How long the app may take to draw a new picture of a page.
const FRAME: Duration = Duration::from_millis(500);

impl Runtime {
    /// Waits until the pages of the app show what the view tree says about them, also on the screen.
    pub(super) fn wait_for_pages(&self) {
        for vm in self.with_windows().iter().filter(|vm| crate::web::wait_for_pictures(vm)) {
            // The main thread hears of new pictures in order, so after this it has asked for the frame.
            let end = Instant::now() + FRAME;
            if self.on_main_of(vm, |_| Ok(())).is_ok() {
                while (clock::is_awaited(vm) || renderer::is_busy(vm)) && Instant::now() < end {
                    std::thread::sleep(STEP);
                }
            }
        }
    }

    /// Returns when the main thread has slept, no frame was on its way and the screen has not changed for some time.
    pub(super) fn wait_for_idle(&self, quiet_ms: u64, timeout_ms: u64) -> Result<(), Failure> {
        let screen = screen::of(&self.vm);
        // A cursor that blinks is no work of the app. On a computer with much other work, its frames would leave no time of quiet.
        let _still = crate::web::hold_cursors(&self.vm);
        let start = Instant::now();
        let mut last_frame = None;
        loop {
            if self.session.has_ended() {
                return Err(Failure::new(FailureKind::Ended, "the session has ended"));
            }
            // While a call to another process is on its way, the main thread there still sleeps. This comes before the look at the
            // threads: a call that has arrived by now has woken its thread.
            let is_told = self.vm.os().binder().is_some_and(|binder| binder.has_one_way_calls());
            // While a process begins for an activity, nothing is drawn and no thread of it works yet.
            let (all, begins) = self.at_work();
            // The one that has worked last counts.
            let asleep = all.iter().map(|vm| looper::main(vm)?.asleep_since()).collect::<Option<Vec<_>>>();
            let asleep = asleep.and_then(|all| all.into_iter().max());
            // On a computer with much other work a frame can take longer than the time of quiet.
            let is_awaited = all.iter().any(|vm| clock::is_awaited(vm));
            let (draws, has_page) =
                (all.iter().any(|vm| renderer::is_busy(vm)), all.iter().any(|vm| crate::web::is_drawing(vm)));
            if begins || is_told || is_awaited || draws || has_page {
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
                    _ if begins => "a process of the app begins",
                    _ if draws => "a frame is being drawn",
                    _ if is_awaited => "the app waits for the next frame",
                    _ if has_page => "a page is being drawn",
                    _ if is_told => "a call to another process is on its way",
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
