//! What a session gives up while its screen stands still. Everything comes back when somebody uses it.

use std::time::Duration;

use bareapk_mem::Rest;
use bareapk_vm::Vm;

/// A screen without a new picture for this time rests.
const DELAY: Duration = Duration::from_secs(2);

struct Quiet(Rest);

/// Notes that the session works. Call it for each frame.
pub(crate) fn busy(vm: &Vm) {
    vm.extension_or(|| Quiet(Rest::after(DELAY, rest))).0.used();
}

fn rest() {
    bareapk_gfx::canvas::clear_glyph_cache();
    bareapk_gfx::text::clear_cache();
    bareapk_gfx::bitmap::pack_bitmaps();
    bareapk_mem::release_files();
}
