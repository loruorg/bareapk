//! `android.view`: surfaces, the clock of the screen, and input.

pub(crate) mod clock;
pub(crate) mod input;
pub(crate) mod keys;
pub(crate) mod motion;
mod pace;
pub(crate) mod scale;
pub(crate) mod surface;
mod velocity;

use bareapk_vm::Registry;

pub(super) fn register(reg: &mut Registry) {
    clock::register(reg);
    input::register(reg);
    keys::register(reg);
    motion::register(reg);
    surface::register(reg);
    velocity::register(reg);
}
