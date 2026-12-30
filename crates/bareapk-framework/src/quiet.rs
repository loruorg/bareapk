//! What a session gives up while its screen stands still. Everything comes back when somebody uses it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use bareapk_mem::Rest;
use bareapk_vm::Vm;

use crate::natives::media;
use crate::natives::os::looper;
use crate::{natives, screen, session};

/// How often the frames of an app are counted while it works.
const DELAY: Duration = Duration::from_secs(1);
/// An app that shows no more pictures than this in a second stands still. A cursor blinks twice.
const FEW: u32 = 3;
/// The longest time between the rests of an app that does something now and then is `DELAY` doubled so often.
const LONGEST: u32 = 5;
/// The daemons of Java have freed the native objects that a collection has found after this time.
const DAEMONS: Duration = Duration::from_millis(300);
/// An app that never stops gives the pages of files back after each such time. Those that it needs come back at once, and
/// what only the start has read stays away.
const FILES: Duration = Duration::from_secs(3);
/// Less garbage than this is not worth a collection.
const GARBAGE: usize = 1 << 20;

pub(crate) struct Quiet {
    frames: Frames,
    /// Looks whether the app stands still. If so, a collection and the rest.
    check: Rest,
    rest: Rest,
    files: Rest,
}

/// Tells an app that works from one that shows a picture now and then.
struct Frames {
    /// Pictures since the last check, and between the two before.
    count: AtomicU32,
    before: AtomicU32,
    /// Rests since the app has worked.
    rests: AtomicU32,
}

impl Default for Frames {
    fn default() -> Self {
        // The start is work.
        Self { count: AtomicU32::new(0), before: AtomicU32::new(u32::MAX), rests: AtomicU32::new(0) }
    }
}

impl Frames {
    fn check(&self) -> bool {
        let (count, seconds) = (self.count.swap(0, Relaxed), self.seconds());
        let before = self.before.swap(count, Relaxed);
        // One second is too short to tell, for example while an app waits for its data.
        let still =
            if seconds == 1 { count.saturating_add(before) <= 2 * FEW } else { count <= seconds * FEW };
        if still {
            self.rests.fetch_add(1, Relaxed)
        } else {
            self.rests.swap(0, Relaxed)
        };
        still
    }

    fn seconds(&self) -> u32 {
        1 << self.rests.load(Relaxed).min(LONGEST)
    }

    /// Time until the next check. The caches of a cursor that blinks should not be filled again all the time.
    fn delay(&self) -> Duration {
        DELAY * self.seconds()
    }
}

/// Starts to look after a session, also when its app never shows a picture.
pub(crate) fn watch(vm: &Arc<Vm>) {
    let run = |work: fn(&Arc<Vm>)| {
        let vm = Arc::downgrade(vm);
        move || {
            if let Some(vm) = vm.upgrade() {
                work(&vm);
            }
        }
    };
    let quiet = || Quiet {
        frames: Frames::default(),
        check: Rest::after(DELAY, run(check)),
        rest: Rest::after(DAEMONS, run(give_up)),
        files: Rest::after(FILES, bareapk_mem::release_files),
    };
    screen::of(vm).quiet.get_or_init(quiet).check.used();
}

impl Quiet {
    /// Notes a new picture.
    pub fn frame(&self) {
        self.frames.count.fetch_add(1, Relaxed);
        self.check.used_a_little(self.frames.delay());
        // Windows can only take all pages of a process at once, and that is too slow for one that works.
        if !cfg!(windows) {
            self.files.used_a_little(FILES);
        }
    }

    /// Notes that somebody has looked at the screen, which needs memory but is no work of the app.
    pub fn look(&self) {
        self.rest.used_a_little(DELAY);
    }
}

fn check(vm: &Arc<Vm>) {
    let screen = screen::of(vm);
    let Some(quiet) = screen.quiet.get() else { return };
    if !quiet.frames.check() {
        quiet.check.used_a_little(DELAY);
        return;
    }
    if media::is_playing(vm) {
        // Apps forget to keep their players, and a phone in use collects so rarely that they play to the end.
        quiet.check.used_a_little(quiet.frames.delay());
    } else if vm.allocated_since_collection() >= GARBAGE
        // Small apps never fill enough of the heap for a collection, so their dead objects would stay for ever.
        && let Some(main) = looper::main(vm)
    {
        main.post(|env| {
            env.collect_garbage();
            env.vm().trim_heap();
            tidy_thread();
            Ok(())
        });
    }
    quiet.rest.used();
}

/// Gives up what the calling thread keeps for itself. No other thread can do that.
pub(crate) fn tidy_thread() {
    bareapk_gfx::forget_thread_buffers();
    bareapk_mem::empty_thread_cache();
    bareapk_mem::trim_stack();
}

fn give_up(vm: &Arc<Vm>) {
    // The host first, because it must not get a picture meanwhile.
    let screen = screen::of(vm);
    if !screen.rest(session::of(vm).as_deref())
        && let Some(quiet) = screen.quiet.get()
    {
        quiet.look();
    }
    natives::database::release_memory(vm);
    bareapk_gfx::clear_caches();
    bareapk_gfx::bitmap::rest_bitmaps();
    bareapk_mem::release_files();
    // Last, because the work above can need the runtime.
    let own = Arc::downgrade(vm);
    vm.sleep(move || {
        // An app that wakes up without a picture can sleep again, too.
        if let Some(vm) = own.upgrade()
            && let Some(quiet) = screen::of(&vm).quiet.get()
        {
            quiet.check.used_a_little(quiet.frames.delay());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_is_no_work() {
        let frames = Frames::default();
        let show = |count| _ = frames.count.fetch_add(count, Relaxed);
        assert!(!frames.check(), "it has started a moment ago");
        show(60);
        assert!(!frames.check());
        show(2);
        assert!(!frames.check(), "it has worked a moment ago");
        for seconds in [1, 2, 4, 8, 16, 32, 32] {
            assert_eq!(frames.delay(), DELAY * seconds);
            show(2 * seconds);
            assert!(frames.check());
        }
        show(32 * 20);
        assert!(!frames.check(), "it works again");
        assert_eq!(frames.delay(), DELAY);
    }
}
