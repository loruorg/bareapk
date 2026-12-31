//! Nice values. A program may have to ask the service `rtkit` for a low one, which desktops have for their sound.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::{SOUND, rtkit};

/// What the service gives to programs of a person who sits at the computer.
const FROM_SERVICE: i32 = -11;

/// The service has said no, or there is none. It says the same for the next thread.
static REFUSED: AtomicBool = AtomicBool::new(false);

pub struct Right {
    before: i32,
    /// The service answers later. The thread may not want it any more by then.
    wanted: Arc<AtomicBool>,
}

/// Zero as the thread is the caller.
fn set(thread: i32, nice: i32) -> bool {
    // SAFETY: the call takes numbers only. Linux has a nice value for each thread.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, thread as libc::id_t, nice) == 0 }
}

pub fn now() -> i32 {
    // SAFETY: the call takes numbers only.
    unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }
}

impl Right {
    /// The same without the service.
    pub fn take_at_once() -> Option<Right> {
        let before = now();
        (before <= SOUND || set(0, SOUND)).then(|| Right { before, wanted: Arc::default() })
    }

    pub fn take() -> Option<Right> {
        if let Some(right) = Right::take_at_once() {
            return Some(right);
        }
        let right = Right { before: now(), wanted: Arc::new(AtomicBool::new(true)) };
        if REFUSED.load(Relaxed) {
            return None;
        }
        // SAFETY: the call has no arguments.
        let thread = unsafe { libc::gettid() };
        let (before, wanted) = (right.before, right.wanted.clone());
        // The service may have to start first. The sound does not wait for it.
        let ask = move || {
            if rtkit::raise(thread, FROM_SERVICE).is_err() {
                REFUSED.store(true, Relaxed);
            } else if !wanted.load(Relaxed) {
                set(thread, before);
            }
        };
        std::thread::Builder::new().name("priority".into()).spawn(ask).ok()?;
        Some(right)
    }
}

impl Drop for Right {
    fn drop(&mut self) {
        self.wanted.store(false, Relaxed);
        set(0, self.before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_gives_what_it_promises() {
        std::thread::spawn(|| {
            // SAFETY: the call has no arguments.
            let thread = unsafe { libc::gettid() };
            match rtkit::raise(thread, FROM_SERVICE) {
                Ok(()) => assert_eq!(now(), FROM_SERVICE),
                // It asks whether the person sits at the computer, and there may be none.
                Err(e) => eprintln!("skipped: {e}"),
            }
        })
        .join()
        .unwrap();
    }
}
