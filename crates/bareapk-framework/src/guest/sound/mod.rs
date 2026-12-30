//! Sound for machine code: `libaaudio` and `libOpenSLES`, over the mixer that the Java classes use too.

pub(super) mod aaudio;
pub(super) mod opensl;

use std::sync::Arc;
use std::thread::ThreadId;

use bareapk_media::pcm::places_for;
use bareapk_native::Thread;
use parking_lot::{Condvar, Mutex};

use super::{Answer, FloatFunction, Function, Guest, Library};
use crate::session;

impl Guest {
    /// Runs something on a new thread that can call guest code. False when there is no such thread.
    fn worker(&self, t: &Thread, name: &str, f: impl FnOnce(&mut Thread) + Send + 'static) -> bool {
        let (process, vm) = (t.process().clone(), self.vm.clone());
        let run = move || match process.attach() {
            Ok(mut t) => {
                f(&mut t);
                t.detach();
            }
            Err(e) => {
                if let Some(s) = vm.upgrade().and_then(|vm| session::of(&vm)) {
                    s.log_error("sound", &format!("the thread that calls the app has not started: {e}"));
                }
            }
        };
        std::thread::Builder::new().name(name.to_owned()).spawn(run).is_ok()
    }
}

/// Tells who runs a callback of the app, so that the end of an object can wait for it.
#[derive(Default)]
struct Busy {
    thread: Mutex<Option<ThreadId>>,
    changed: Condvar,
}

impl Busy {
    /// Calls a function of the app. `None` when the thread must end.
    fn call(&self, t: &mut Thread, function: u64, arguments: &[u64]) -> Option<u64> {
        *self.thread.lock() = Some(std::thread::current().id());
        let result = t.call(function, arguments);
        *self.thread.lock() = None;
        self.changed.notify_all();
        result.ok()
    }

    /// Waits until no callback runs, unless it is the caller who runs it.
    fn wait(&self) {
        let mut thread = self.thread.lock();
        while thread.is_some_and(|id| id != std::thread::current().id()) {
            self.changed.wait(&mut thread);
        }
    }
}

/// The places of the channels for a mask in the order that both libraries have. A mask that does not fit is not used.
fn places(channels: usize, mask: u32) -> u32 {
    match channels {
        // One channel is on both sides, wherever it says that it is.
        n if n > 1 && mask.count_ones() as usize == n => mask,
        n => places_for(n),
    }
}

/// Bytes of silence.
fn silence(bytes: usize, sample: bareapk_media::pcm::Sample) -> Vec<u8> {
    // Samples of one byte have their middle at 128.
    vec![if sample == bareapk_media::pcm::Sample::U8 { 128 } else { 0 }; bytes]
}

/// The mixer of the session.
fn mixer(g: &Guest) -> Option<Arc<crate::natives::media::Sound>> {
    Some(crate::natives::media::mixer(&*g.vm()?))
}
