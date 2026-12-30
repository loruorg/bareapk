//! What a session gives up while its screen stands still. Everything comes back when somebody uses it.

use std::sync::Arc;
use std::time::Duration;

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

struct Quiet {
    /// A collection, then the rest.
    collect: Rest,
    rest: Rest,
}

fn of(vm: &Arc<Vm>) -> Arc<Quiet> {
    let own = Arc::downgrade(vm);
    vm.extension_or(move || {
        let vm = own.clone();
        let rest = Rest::after(DAEMONS, move || {
            if let Some(vm) = vm.upgrade() {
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
        Quiet { collect, rest }
    })
}

/// Notes that the session works.
pub(crate) fn busy(vm: &Arc<Vm>) {
    of(vm).collect.used();
}

/// Notes a frame that has changed `part` of `all` pixels.
pub(crate) fn frame(vm: &Arc<Vm>, part: i64, all: i64) {
    let quiet = of(vm);
    if part * SMALL >= all { quiet.collect.used() } else { quiet.rest.used_a_little(DELAY) }
}

/// Small apps never fill enough of the heap for a collection, so their dead objects would stay for ever.
fn collect(vm: &Arc<Vm>) {
    if media::is_playing(vm) {
        // Apps forget to keep their players, and a phone in use collects so rarely that they play to the end.
        busy(vm);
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
    screen::of(vm).rest(session::of(vm).as_deref());
    natives::database::release_memory(vm);
    bareapk_gfx::clear_caches();
    bareapk_gfx::bitmap::rest_bitmaps();
    bareapk_mem::release_files();
}
