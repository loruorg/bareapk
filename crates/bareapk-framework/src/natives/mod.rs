//! Native methods of `android.*`. One file for each area; each one adds itself in [`register`].

mod animation;
pub(crate) mod camera;
pub(crate) mod content;
pub(crate) mod database;
pub(crate) mod graphics;
mod local_socket;
pub(crate) mod media;
mod network;
pub(crate) mod os;
mod sensors;
pub(crate) mod text;
mod util;
pub(crate) mod view;

use bareapk_vm::Registry;

pub(crate) fn register(reg: &mut Registry) {
    animation::register(reg);
    local_socket::register(reg);
    media::register(reg);
    network::register(reg);
    sensors::register(reg);
    util::register(reg);
    os::register(reg);
    text::register(reg);
    camera::register(reg);
    content::register(reg);
    database::register(reg);
    graphics::register(reg);
    view::register(reg);
    crate::system::permissions::register(reg);
}
