//! `android.graphics`: shapes, bitmaps, canvases and what they are drawn with, over `bareapk-gfx`.

mod animator;
pub(crate) mod bitmap;
pub(crate) mod canvas;
mod decode;
mod filters;
mod gainmap;
mod image_decoder;
mod matrix;
mod nine_patch;
mod node;
mod paint;
mod path;
pub(crate) mod peers;
mod pixels;
mod places;
mod recording;
mod region;
mod renderer;
mod shader;
mod streams;
mod texture;
mod vector;

use bareapk_vm::Registry;

pub(super) fn register(reg: &mut Registry) {
    animator::register(reg);
    bitmap::register(reg);
    canvas::register(reg);
    decode::register(reg);
    filters::register(reg);
    gainmap::register(reg);
    image_decoder::register(reg);
    matrix::register(reg);
    nine_patch::register(reg);
    node::register(reg);
    paint::register(reg);
    path::register(reg);
    recording::register(reg);
    region::register(reg);
    renderer::register(reg);
    shader::register(reg);
    texture::register(reg);
    vector::register(reg);
}
