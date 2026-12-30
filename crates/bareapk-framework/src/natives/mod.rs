//! Native methods of `android.*`. One file for each area; each one adds itself in [`register`].

pub(crate) mod content;
pub(crate) mod os;
mod util;
pub(crate) mod view;

use bareapk_vm::Registry;

pub(crate) fn register(reg: &mut Registry) {
    util::register(reg);
    os::register(reg);
    content::register(reg);
    view::register(reg);
}
