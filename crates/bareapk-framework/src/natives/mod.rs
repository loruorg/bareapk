//! Native methods of `android.*`. One file for each area; each one adds itself in [`register`].

mod animation;
mod audio;
mod codecs;
pub(crate) mod content;
mod database;
pub(crate) mod graphics;
mod network;
pub(crate) mod os;
mod sensors;
pub(crate) mod text;
mod util;
pub(crate) mod view;

use bareapk_vm::Registry;

pub(crate) fn register(reg: &mut Registry) {
    animation::register(reg);
    audio::register(reg);
    codecs::register(reg);
    network::register(reg);
    sensors::register(reg);
    util::register(reg);
    os::register(reg);
    text::register(reg);
    content::register(reg);
    database::register(reg);
    graphics::register(reg);
    view::register(reg);
}
