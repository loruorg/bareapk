//! What a session gives up while its screen stands still. Everything comes back when somebody uses it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use bareapk_mem::Rest;
use bareapk_vm::Vm;

use crate::gl::Gl;
use crate::natives::media;
use crate::natives::os::looper;
use crate::{natives, screen, session};

/// How long the frames of an app are counted before it can rest.
const DELAY: Duration = Duration::from_secs(2);
/// An app that shows no more pictures than this in that time stands still. A cursor blinks twice in a second.
const FEW: u32 = 6;
/// The longest time between the rests of an app that shows a picture now and then is `DELAY` doubled so often.
const LONGEST: u32 = 3;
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
#[derive(Default)]
struct Frames {
    /// Pictures since the last check.
    count: AtomicU32,
    /// Rests since the app has worked.
    rests: AtomicU32,
}

impl Frames {
    fn check(&self) -> bool {
        let still = self.count.swap(0, Relaxed) <= FEW;
        if still {
            self.rests.fetch_add(1, Relaxed)
        } else {
            self.rests.swap(0, Relaxed)
        };
        still
    }

    /// Time until the next check. The caches of a cursor that blinks should not be filled again all the time.
    fn delay(&self) -> Duration {
        DELAY * (1 << self.rests.load(Relaxed).min(LONGEST))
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
            // The app may have started a sound before this had its turn.
            if media::is_playing(env.vm()) {
                return Ok(());
            }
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
    if let Some(gl) = vm.known_extension::<Gl>() {
        gl.egl.rest();
    }
    natives::database::release_memory(vm);
    bareapk_gfx::clear_caches();
    bareapk_gfx::bitmap::rest_bitmaps();
    bareapk_mem::release_files();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_is_no_work() {
        let frames = Frames::default();
        let show = |count| (0..count).for_each(|_| _ = frames.count.fetch_add(1, Relaxed));
        show(60);
        assert!(!frames.check());
        assert_eq!(frames.delay(), DELAY);
        for times in [2, 4, 8, 8] {
            show(4);
            assert!(frames.check());
            assert_eq!(frames.delay(), DELAY * times);
        }
        show(FEW + 1);
        assert!(!frames.check(), "it works again");
        assert_eq!(frames.delay(), DELAY);
    }
}
