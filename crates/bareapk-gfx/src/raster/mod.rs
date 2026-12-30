//! From shapes to pixels.

pub(crate) mod band;
pub(crate) mod blend;
pub(crate) mod blit;
pub(crate) mod brush;
pub(crate) mod coverage;
pub(crate) mod format;
pub(crate) mod lanes;
pub(crate) mod math;
pub(crate) mod mesh;
pub(crate) mod pool;
pub mod rows;
pub(crate) mod scene;
pub(crate) mod shape;
pub(crate) mod simd;

pub use blend::{BlendMode, blend_one};
pub use format::{PixelFormat, f16_to_f32, f32_to_f16};
pub use pool::Pool;
pub use simd::force_portable;
