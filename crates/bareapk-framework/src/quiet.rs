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

/// How often the frames of an app are counted while it works.
const DELAY: Duration = Duration::from_secs(1);
/// An app that shows no more pictures than this in a second stands still. A cursor blinks twice.
const FEW: u32 = 3;
/// The longest time between the rests of an app that does something now and then is `DELAY` doubled so often.
const LONGEST: u32 = 5;
/// The daemons of Java have freed the native objects that a collection has found after this time.
const DAEMONS: Duration = Duration::from_millis(300);
/// An app that never stops gives the pages of files back after this time. Those that it needs come back at once, and what
/// only the start has read stays away. The times after that are four times as long, up to twice.
const FILES: Duration = Duration::from_secs(3);
/// A runtime that wakes up without a picture sleeps again after this time, and after four times as long each further time, up
/// to a minute. To pack and unpack its memory takes about 50 ms.
const NAP: Duration = Duration::from_secs(1);
const LAST_NAP: u32 = 3;
/// Less garbage than this is not worth a collection.
const GARBAGE: usize = 1 << 20;

pub(crate) struct Quiet {
    frames: Frames,
    /// Looks whether the app stands still. If so, a collection and the rest.
    check: Rest,
    rest: Rest,
    files: Rest,
    /// The runtime sleeps again. It counts how often that was since the app has worked.
    nap: Rest,
    naps: AtomicU32,
    /// How often the session has rested, and how often it only gave pages of files back.
    pub rests: AtomicU32,
    pub releases: AtomicU32,
}

/// Tells an app that works from one that shows a picture now and then.
struct Frames {
    /// Pictures since the last check, and between the two before.
    count: AtomicU32,
    before: AtomicU32,
    /// Grows with each rest, and shrinks while the app works.
    level: AtomicU32,
}

impl Default for Frames {
    fn default() -> Self {
        // The start is work.
        Self { count: AtomicU32::new(0), before: AtomicU32::new(u32::MAX), level: AtomicU32::new(0) }
    }
}

impl Frames {
    fn check(&self) -> bool {
        let (count, seconds) = (self.count.swap(0, Relaxed), self.seconds());
        let before = self.before.swap(count, Relaxed);
        // One second is too short to tell, for example while an app waits for its data.
        let still =
            if seconds == 1 { count.saturating_add(before) <= 2 * FEW } else { count <= seconds * FEW };
        // An app that works and stops in turns must not rest each time.
        let level = self.level.load(Relaxed);
        let next = if still { (level + 2).min(LONGEST) } else { level.saturating_sub(1) };
        self.level.store(next, Relaxed);
        still
    }

    fn seconds(&self) -> u32 {
        1 << self.level.load(Relaxed)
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
        files: Rest::after(FILES, run(release_files)),
        nap: Rest::after(NAP, run(sleep)),
        naps: AtomicU32::new(0),
        rests: AtomicU32::new(0),
        releases: AtomicU32::new(0),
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
            self.files.used_a_little(FILES * (1 << (2 * self.releases.load(Relaxed).min(2))));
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
        quiet.naps.store(0, Relaxed);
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

fn release_files(vm: &Arc<Vm>) {
    if let Some(quiet) = screen::of(vm).quiet.get() {
        quiet.releases.fetch_add(1, Relaxed);
    }
    bareapk_mem::release_files();
}

fn give_up(vm: &Arc<Vm>) {
    // The host first, because it must not get a picture meanwhile.
    let screen = screen::of(vm);
    let is_alone = screen.rest(session::of(vm).as_deref());
    if let Some(quiet) = screen.quiet.get() {
        quiet.rests.fetch_add(1, Relaxed);
        if !is_alone {
            quiet.look();
        }
    }
    if let Some(gl) = vm.known_extension::<Gl>() {
        gl.egl.rest();
    }
    natives::database::release_memory(vm);
    bareapk_gfx::clear_caches();
    bareapk_gfx::bitmap::rest_bitmaps();
    bareapk_mem::release_pages();
    if let Some(quiet) = screen.quiet.get() {
        // The daemons of Java have work after a collection. They would wake the runtime at once.
        quiet.nap.used();
    }
}

/// Lets the runtime sleep. A thread that wakes it often does nothing that somebody sees, and then it sleeps again.
fn sleep(vm: &Arc<Vm>) {
    let screen = screen::of(vm);
    // With new pictures there comes another rest.
    if screen.quiet.get().is_none_or(|quiet| quiet.frames.count.load(Relaxed) > 0) {
        return;
    }
    let own = Arc::downgrade(vm);
    let again = move || {
        if let Some(vm) = own.upgrade()
            && let Some(quiet) = screen::of(&vm).quiet.get()
        {
            let naps = quiet.naps.fetch_add(1, Relaxed);
            quiet.nap.used_a_little(NAP * (1 << (2 * naps.min(LAST_NAP))));
        }
    };
    let tries = screen.quiet.get().map_or(0, |quiet| quiet.naps.load(Relaxed));
    // Without a sleep a thread was busy, or there is nothing to win. Some more tries tell.
    if vm.sleep(again.clone()).is_none() && tries < LAST_NAP {
        again();
    }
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
        for seconds in [1, 4, 16, 32, 32] {
            assert_eq!(frames.delay(), DELAY * seconds);
            show(2 * seconds);
            assert!(frames.check());
        }
        show(32 * 20);
        assert!(!frames.check(), "it works again");
        assert_eq!(frames.delay(), DELAY * 16);
        for seconds in [8, 4, 2, 1, 1] {
            show(60 * seconds);
            assert!(!frames.check());
            assert_eq!(frames.delay(), DELAY * seconds);
        }
    }
}
