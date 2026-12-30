//! `android.graphics`: shapes, bitmaps, canvases and what they are drawn with, over `bareapk-gfx`.

pub(crate) mod bitmap;
pub(crate) mod canvas;
mod filters;
mod gainmap;
mod matrix;
mod nine_patch;
mod paint;
mod path;
pub(crate) mod peers;
mod pixels;
mod region;
mod shader;
mod streams;

use bareapk_vm::Registry;

pub(super) fn register(reg: &mut Registry) {
    bitmap::register(reg);
    canvas::register(reg);
    filters::register(reg);
    gainmap::register(reg);
    matrix::register(reg);
    nine_patch::register(reg);
    paint::register(reg);
    path::register(reg);
    region::register(reg);
    shader::register(reg);
}
