//! What a session gives up while its screen stands still. Everything comes back when somebody uses it.

use std::sync::Arc;
use std::time::Duration;

use bareapk_gfx::geom::IRect;
use bareapk_mem::Rest;
use bareapk_vm::Vm;

use crate::natives::media;
use crate::natives::os::looper;
use crate::{natives, screen, session};

/// A screen without a new picture for this time is quiet.
const DELAY: Duration = Duration::from_secs(2);
/// The daemons of Java have freed the native objects that a collection has found after this time.
const DAEMONS: Duration = Duration::from_millis(300);
/// A frame that changes less than this part of the screen is no work, such as a cursor that blinks.
const SMALL: i64 = 32;
/// Less garbage than this is not worth a collection.
const GARBAGE: usize = 1 << 20;

pub(crate) struct Quiet {
    /// A collection, then the rest.
    collect: Rest,
    rest: Rest,
}

/// Starts to look after a session, also when its app never shows a picture.
pub(crate) fn watch(vm: &Arc<Vm>) {
    let own = Arc::downgrade(vm);
    let of = own.clone();
    let rest = Rest::after(DAEMONS, move || {
        if let Some(vm) = of.upgrade() {
            give_up(&vm);
        }
    });
    let later = rest.clone();
    let collect = Rest::after(DELAY, move || {
        if let Some(vm) = own.upgrade() {
            collect(&vm);
        }
        later.used();
    });
    screen::of(vm).quiet.get_or_init(|| Quiet { collect, rest }).collect.used();
}

impl Quiet {
    /// Notes a picture of `width * height` pixels that differs from the one before in one part.
    pub fn frame(&self, part: IRect, (width, height): (u32, u32)) {
        let pixels = i64::from(part.width().max(0)) * i64::from(part.height().max(0));
        if pixels * SMALL >= i64::from(width) * i64::from(height) { self.collect.used() } else { self.look() }
    }

    /// Notes that somebody has looked at the screen, which needs memory but is no work of the app.
    pub fn look(&self) {
        self.rest.used_a_little(DELAY);
    }
}

/// Small apps never fill enough of the heap for a collection, so their dead objects would stay for ever.
fn collect(vm: &Arc<Vm>) {
    if media::is_playing(vm) {
        // Apps forget to keep their players, and a phone in use collects so rarely that they play to the end.
        if let Some(quiet) = screen::of(vm).quiet.get() {
            quiet.collect.used();
        }
        return;
    }
    if vm.allocated_since_collection() < GARBAGE {
        return;
    }
    if let Some(main) = looper::main(vm) {
        main.post(|env| {
            env.collect_garbage();
            env.vm().trim_heap();
            tidy_thread();
            Ok(())
        });
    }
}

/// Gives up what the calling thread keeps for itself. No other thread can do that.
pub(crate) fn tidy_thread() {
    bareapk_gfx::forget_thread_buffers();
    bareapk_mem::empty_thread_cache();
    bareapk_mem::trim_stack();
}

fn give_up(vm: &Vm) {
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
}
