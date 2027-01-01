//! `android.view`: surfaces, the clock of the screen, and input.

mod beat;
pub(crate) mod capture;
pub(crate) mod clock;
#[cfg(feature = "code")]
pub(crate) mod control;
pub(crate) mod input;
pub(crate) mod keys;
pub(crate) mod motion;
pub(crate) mod scale;
pub(crate) mod surface;
pub(crate) mod transaction;
mod velocity;
pub(crate) mod window_infos;

use bareapk_vm::Registry;

pub(super) fn register(reg: &mut Registry) {
    capture::register(reg);
    clock::register(reg);
    input::register(reg);
    keys::register(reg);
    motion::register(reg);
    surface::register(reg);
    transaction::register(reg);
    velocity::register(reg);
    window_infos::register(reg);
}
