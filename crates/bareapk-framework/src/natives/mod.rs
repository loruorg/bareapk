//! Native methods of `android.*`. One file for each area; each one adds itself in [`register`].

mod animation;
mod audio;
pub(crate) mod content;
#[allow(dead_code, private_interfaces)] // Parts of it wait for the natives of `RecordingCanvas`.
pub(crate) mod graphics;
mod network;
pub(crate) mod os;
pub(crate) mod text;
mod util;
pub(crate) mod view;

use bareapk_vm::Registry;

pub(crate) fn register(reg: &mut Registry) {
    animation::register(reg);
    audio::register(reg);
    network::register(reg);
    util::register(reg);
    os::register(reg);
    text::register(reg);
    content::register(reg);
    graphics::register(reg);
    view::register(reg);
}
