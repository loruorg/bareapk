//! `android.graphics`: shapes, bitmaps, canvases and what they are drawn with, over `bareapk-gfx`.

pub(crate) mod animator;
pub(crate) mod bitmap;
pub(crate) mod canvas;
mod decode;
mod fence;
mod filters;
mod gainmap;
pub(crate) mod hardware_buffer;
mod image_decoder;
mod matrix;
mod mesh;
mod nine_patch;
mod node;
mod paint;
mod path;
#[cfg(feature = "pdf")]
mod pdf;
#[cfg(not(feature = "pdf"))]
#[path = "../../without/pdf.rs"]
mod pdf;
pub(crate) mod peers;
mod picture;
mod pixels;
mod places;
mod recording;
mod region;
pub(crate) mod renderer;
mod renderscript;
mod shader;
pub(crate) mod streams;
pub(crate) mod texture;
mod vector;

use bareapk_vm::Registry;

pub(super) fn register(reg: &mut Registry) {
    animator::register(reg);
    bitmap::register(reg);
    canvas::register(reg);
    decode::register(reg);
    fence::register(reg);
    filters::register(reg);
    gainmap::register(reg);
    hardware_buffer::register(reg);
    image_decoder::register(reg);
    matrix::register(reg);
    mesh::register(reg);
    nine_patch::register(reg);
    node::register(reg);
    paint::register(reg);
    path::register(reg);
    pdf::register(reg);
    picture::register(reg);
    recording::register(reg);
    region::register(reg);
    renderer::register(reg);
    renderscript::register(reg);
    shader::register(reg);
    texture::register(reg);
    vector::register(reg);
}
