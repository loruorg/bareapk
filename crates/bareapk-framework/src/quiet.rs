//! What a session gives up while its screen stands still. Everything comes back when somebody uses it.

use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_mem::Rest;
use bareapk_vm::Vm;

use crate::natives::os::looper;
use crate::{natives, screen, session};

/// A screen without a new picture for this time is quiet.
const DELAY: Duration = Duration::from_secs(2);
/// The daemons of Java have freed the native objects that a collection has found after this time.
const DAEMONS: Duration = Duration::from_millis(300);
/// A frame that changes less than this part of the screen is no work, such as a cursor that blinks.
const SMALL: i64 = 32;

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
            collect(&own);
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
    if part * SMALL >= all { quiet.collect.used() } else { quiet.rest.used_a_little() }
}

/// Small apps never fill enough of the heap for a collection, so their dead objects would stay for ever.
fn collect(vm: &Weak<Vm>) {
    let main = vm.upgrade().and_then(|vm| looper::main(&vm));
    if let Some(main) = main {
        main.post(|env| {
            env.collect_garbage();
            env.vm().trim_heap();
            bareapk_mem::trim_stack();
            Ok(())
        });
    }
}

fn give_up(vm: &Vm) {
    // The host first, because it must not get a picture meanwhile.
    screen::of(vm).rest(session::of(vm).as_deref());
    natives::database::release_memory(vm);
    bareapk_gfx::canvas::clear_glyph_cache();
    bareapk_gfx::text::clear_cache();
    bareapk_gfx::bitmap::pack_bitmaps();
    bareapk_mem::release_files();
}
