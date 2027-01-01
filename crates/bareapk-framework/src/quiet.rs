//! What a session gives up while its screen stands still. Everything comes back when somebody uses it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use bareapk_mem::Rest;
use bareapk_vm::Vm;

use crate::natives::media;
use crate::natives::os::looper;
use crate::services::{activity, shortcut};
use crate::session::Session;
use crate::{natives, screen, session};

/// How often the frames of an app are counted while it works.
const DELAY: Duration = Duration::from_secs(1);
/// An app that shows no more pictures than this in a second stands still. A cursor blinks twice.
const FEW: u32 = 3;
/// The longest time between the rests of an app that does something now and then is `DELAY` doubled so often.
const LONGEST: u32 = 5;
/// The daemons of Java have freed the native objects that a collection has found after this time.
const DAEMONS: Duration = Duration::from_millis(300);
/// An app that nobody sees has stopped its activities and given up most of its pictures after this time.
const STOPPED: Duration = Duration::from_millis(500);
/// The runtime sleeps this long after the rest. When it wakes up it sleeps again after the same time, and after twice as long
/// each further time, up to a minute.
const NAP: Duration = Duration::from_millis(250);
const LAST_NAP: u32 = 8;
/// To pack and unpack the memory takes about 50 ms. A sleep of this length is worth it.
const LONG_NAP: Duration = Duration::from_secs(5);
/// What an app does not use for so long after the first sleep is packed more tightly, and the memory of its own code is packed,
/// too. That takes too much time for each sleep.
const LONG_REST: Duration = Duration::from_secs(30);
/// An app that never stops has worked for long after so many checks.
const LONG_WORK: u32 = 32;

pub(crate) struct Quiet {
    frames: Frames,
    /// Looks whether the app stands still. If so, a collection and the rest.
    check: Rest,
    rest: Rest,
    /// How many times in a row the app has worked. An app that never stops gives the pages of files back now and then. Those
    /// that it needs come back at once, and what only the start has read stays away.
    busy: AtomicU32,
    /// The runtime sleeps again.
    nap: Rest,
    naps: Naps,
    /// Packs more tightly.
    long: Rest,
    /// Gives the graphics card back when nobody sees the app.
    unseen: Rest,
    /// How often the session has rested, and how often it only gave pages of files back.
    pub rests: AtomicU32,
    pub releases: AtomicU32,
}

/// How often the runtime has slept in vain since the app has worked.
#[derive(Default)]
struct Naps(AtomicU32);

impl Naps {
    /// The time until the next sleep, after one of this length.
    fn next(&self, slept: Duration) -> Duration {
        if slept >= LONG_NAP {
            self.0.store(0, Relaxed);
        }
        NAP * (1 << self.0.fetch_add(1, Relaxed).min(LAST_NAP))
    }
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
        busy: AtomicU32::new(0),
        nap: Rest::after(NAP, run(sleep)),
        naps: Naps::default(),
        long: Rest::after(LONG_REST, run(pack_tightly)),
        unseen: Rest::after(STOPPED, run(leave_unseen)),
        rests: AtomicU32::new(0),
        releases: AtomicU32::new(0),
    };
    if let Some(session) = session::of(vm) {
        session.quiet.get_or_init(quiet).check.used();
    }
    // Apps forget to keep their players, and a phone in use collects so rarely that they play to the end.
    let of = Arc::downgrade(vm);
    vm.keep_garbage_while(move || of.upgrade().is_some_and(|vm| media::is_playing(&vm)));
}

/// Notes that nobody sees the app any more.
pub(crate) fn unseen(vm: &Arc<Vm>) {
    if let Some(quiet) = session::of(vm).as_ref().and_then(|session| session.quiet.get()) {
        quiet.unseen.used();
    }
}

impl Quiet {
    /// Notes a new picture.
    pub fn frame(&self) {
        self.frames.count.fetch_add(1, Relaxed);
        self.check.used_a_little(self.frames.delay());
    }

    /// True if pages of files have left the session since its start.
    pub fn has_given_back(&self) -> bool {
        self.rests.load(Relaxed) + self.releases.load(Relaxed) > 0
    }

    /// Notes that somebody has looked at the screen, which needs memory but is no work of the app.
    pub fn look(&self) {
        self.rest.used_a_little(DELAY);
    }
}

fn check(vm: &Arc<Vm>) {
    let Some(session) = session::of(vm) else { return };
    let Some(quiet) = session.quiet.get() else { return };
    if !quiet.frames.check() {
        quiet.naps.0.store(0, Relaxed);
        quiet.long.put_off();
        quiet.check.used_a_little(DELAY);
        vm.forget_sleep();
        vm.os().memory().forget_packed();
        session.screen.pack_unused();
        let busy = quiet.busy.fetch_add(1, Relaxed) + 1;
        // Windows can only take all pages of a process at once, and that is too slow for one that works.
        if !cfg!(windows) && (matches!(busy, 3 | 5 | 8 | 16 | 32) || busy.is_multiple_of(64)) {
            release_files(vm);
        }
        // Most memory is from its start. What it still uses comes back at once.
        if busy >= LONG_WORK && busy.is_power_of_two() {
            vm.squeeze();
            vm.pack_in_steps();
            vm.os().memory().pack();
            bareapk_gfx::bitmap::rest_bitmaps();
        }
        return;
    }
    quiet.busy.store(0, Relaxed);
    if media::is_playing(vm) {
        quiet.check.used_a_little(quiet.frames.delay());
    } else if let Some(main) = looper::main(vm)
        && main.asleep_since().is_none_or(|start| start.elapsed() < looper::LONG)
    {
        // It never waits for long, so it has to be asked. The heap looks after its garbage alone.
        main.post(|_| {
            tidy_thread();
            Ok(())
        });
    }
    quiet.rest.used();
}

/// Gives up what the calling thread keeps for itself. No other thread can do that. Threads with a queue of messages do it when
/// they wait for long.
pub(crate) fn tidy_thread() {
    bareapk_gfx::forget_thread_buffers();
    bareapk_mem::empty_thread_cache();
    bareapk_mem::trim_stack();
}

fn release_files(vm: &Arc<Vm>) {
    if let Some(quiet) = session::of(vm).as_ref().and_then(|session| session.quiet.get()) {
        quiet.releases.fetch_add(1, Relaxed);
    }
    bareapk_mem::release_files();
    release_libraries(vm);
    vm.release_image();
}

/// The same for the libraries of the app.
fn release_libraries(vm: &Vm) {
    vm.os().memory().with_read_only_files(|parts| {
        // SAFETY: the app cannot write to these pages, and it cannot change that before this returns.
        unsafe { bareapk_mem::release_unchanged(parts) }
    });
}

fn give_up(vm: &Arc<Vm>) {
    let Some(session) = session::of(vm) else { return };
    let Some(quiet) = session.quiet.get() else { return };
    // The host first, because it must not get a picture meanwhile. Another process can draw on the screen while this one rests.
    let is_alone = leaves_the_screen(&session) || session.screen.rest(Some(&session));
    quiet.rests.fetch_add(1, Relaxed);
    if !is_alone {
        quiet.look();
    }
    shortcut::save_later(vm);
    screen::rest(vm);
    natives::database::release_memory(vm);
    natives::content::asset_manager::release_memory(vm);
    natives::text::release_memory(vm);
    bareapk_gfx::clear_caches();
    bareapk_gfx::bitmap::rest_bitmaps();
    if !Vm::CAN_SLEEP {
        bareapk_mem::release_pages();
    }
    quiet.nap.used();
}

/// If this process leaves the screen alone: one beside the first always does, and the first while pictures of others come.
fn leaves_the_screen(session: &Session) -> bool {
    let has_changed = || session.screen.last_change().is_some_and(|last| last.elapsed() < DELAY);
    session.other().is_some() || session.processes.has_others() && has_changed()
}

/// Lets the runtime sleep. A thread that wakes it often does nothing that somebody sees, and then it sleeps again.
fn sleep(vm: &Arc<Vm>) {
    let Some(session) = session::of(vm) else { return };
    let Some(quiet) = session.quiet.get() else { return };
    // An app that works gets another rest.
    if quiet.frames.count.load(Relaxed) > FEW {
        return;
    }
    // A player looks after its sound many times in a second, so each sleep is in vain until it stops.
    if media::is_playing(vm) {
        quiet.nap.used_a_little(LONG_NAP);
        return;
    }
    let (own, start) = (Arc::downgrade(vm), Instant::now());
    let again = move || {
        if let Some(session) = own.upgrade().and_then(|vm| session::of(&vm))
            && let Some(quiet) = session.quiet.get()
        {
            quiet.nap.used_a_little(quiet.naps.next(start.elapsed()));
        }
    };
    let tries = quiet.naps.0.load(Relaxed);
    if vm.sleep(again.clone()).is_some() {
        quiet.long.used_a_little(LONG_REST);
        bareapk_mem::release_pages();
        release_libraries(vm);
        return;
    }
    if tries == 0 && Vm::CAN_SLEEP {
        release_files(vm);
    }
    if tries < LAST_NAP {
        // A thread was busy, or there is nothing to win. Some more tries tell.
        again();
    }
}

/// On some systems a card costs a program more memory than all else, so the app keeps it only while somebody sees it.
fn leave_unseen(vm: &Arc<Vm>) {
    if activity::is_unseen(vm) {
        leave_card(vm);
    }
}

/// The window lets go of the card first, because it cannot show pictures of a card that is gone.
fn leave_card(vm: &Arc<Vm>) {
    // All processes draw on the same card, and only the first one knows what somebody sees.
    if session::of(vm).is_some_and(|session| leaves_the_screen(&session)) {
        return;
    }
    if screen::has_card(vm) && session::of(vm).is_none_or(|session| session.host.leave_card()) {
        screen::of(vm).rest_cards();
        screen::leave_card(vm);
    }
}

/// For what the app does not use in a long rest.
fn pack_tightly(vm: &Arc<Vm>) {
    // Somebody can still see a window, and then the next picture should not wait.
    if !session::of(vm).is_some_and(|session| session.options.window) {
        leave_card(vm);
    }
    vm.squeeze();
    vm.os().memory().pack();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_in_vain_gets_rare() {
        let naps = Naps::default();
        let short = Duration::from_millis(300);
        for quarters in [1, 2, 4, 8, 16, 32, 64, 128, 256, 256] {
            assert_eq!(naps.next(short), NAP * quarters);
        }
        assert_eq!([naps.next(LONG_NAP), naps.next(short)], [NAP, NAP * 2]);
    }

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
