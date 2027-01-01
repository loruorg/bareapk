//! 2D drawing, text layout and picture files for BareAPK, in pure Rust.
//!
//! - [`path`]: paths, strokes, effects, set operations, regions
//! - [`shader`]: gradients, bitmaps and programs in Android's shading language
//! - [`color`]: colour spaces and colour filters
//! - [`text`]: fonts, shaping, line breaks
//! - [`raster`]: coverage, blend modes, pixel formats
//! - [`scale`]: the picture of a screen in the size of a window

// `max(0).min(1)` turns a value that is not a number into zero, `clamp` would keep it.
#![allow(clippy::manual_clamp)]
// Loops over several arrays with one index are what the compiler turns into vector code.
#![allow(clippy::needless_range_loop)]

pub mod animation;
pub mod bitmap;
pub mod canvas;
pub mod color;
pub mod filter;
pub mod gain;
pub mod geom;
pub mod path;
pub mod picture;
pub mod raster;
pub mod scale;
pub mod shader;
pub mod text;
pub mod vector;

/// Empties what the process keeps to draw faster: masks of letters, words, shadows, results of effects and
/// samples of blur programs. Everything is made again on use.
pub fn clear_caches() {
    canvas::clear_glyph_cache();
    canvas::forget_results();
    text::clear_cache();
    filter::clear_shadows();
    shader::runtime::clear_caches();
}

/// Frees what the calling thread keeps to draw faster. For a thread that has nothing to draw for some time.
pub fn forget_thread_buffers() {
    raster::band::forget_buffers();
    shader::image::forget_buffers();
    shader::pixels::forget_buffers();
    shader::runtime::forget_buffers();
    text::shape::forget_buffers();
}
