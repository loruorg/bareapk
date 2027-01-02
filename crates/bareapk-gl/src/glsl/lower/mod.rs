//! Makes a module of `naga` from a shader of a linked program.
//!
//! Uniforms are blocks of numbers without a type, because the rules of OpenGL for their places differ from those of the
//! systems below. Samplers are numbered over the whole program. A function that takes a sampler is made once for each one
//! that it is called with.

mod entry;
mod expression;
mod function;
mod image;
mod math;
mod memory;
mod module;
mod operator;
mod pass;
mod sample;
mod stages;
mod texture;

pub use image::{format_of, storage_format};
use naga::{Module, ResourceBinding, StorageFormat};
pub use pass::{PLACE as PASSED_PLACE, passed};
pub use stages::{
    Between, GIVEN, HEAD, INNER, LAYER, MADE, OUTER, PATCH, POINT_SIZE, POSITION, STAGES, STARTS, STRIP,
    has_middle, numbers,
};

use super::Stage;
use super::link::Linked;

/// What the state of OpenGL adds to a shader.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Options {
    /// For a graphics system whose pictures start at the top and whose depth goes from 0 to 1.
    pub gpu: bool,
    /// Each vertex becomes a square, for `GL_POINTS`. Only with `gpu`.
    pub points: bool,
    /// Samplers whose texture has depth: one bit for each.
    pub depth: u64,
    /// Textures that the shader reads texel by texel, because the samplers of the card lack something: one bit for each.
    pub by_hand: u64,
    /// Orders of components for samplers whose textures lack a setting for it.
    pub swizzles: Vec<(u32, [Component; 4])>,
    /// Images whose texture has another format than the shader says. The shader works on that format then, as it does on the
    /// cards of phones.
    pub images: Vec<(u32, StorageFormat)>,
    /// Colors that the framebuffer has with another type of number than the shader: one bit for each. They are not written.
    pub dropped: u8,
    /// Colors between 0 and 1 that are multiplied by factors of the back end: one bit for each.
    pub tinted: u8,
    /// Attributes that come as whole numbers and are floats for the shader. True is for those with a sign.
    pub scaled: Vec<(u32, bool)>,
    /// The fragment shader runs for each sample, and all that it gets belongs to the sample.
    pub each_sample: bool,
    /// The near end of the depth has a larger number than the far end.
    pub reversed: bool,
    /// The card has no word for tests before the shader, so it decides itself.
    pub no_early_tests: bool,
    /// The vertices are done already, and the shader gives them away as they are.
    pub passed: bool,
}

/// A component of a texel, or a number in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Component {
    X,
    Y,
    Z,
    W,
    Zero,
    One,
}

/// Groups of bindings.
pub const UNIFORMS: u32 = 0;
pub const TEXTURES: u32 = 1;
pub const STORAGE: u32 = 2;

/// Bindings in [`UNIFORMS`].
pub const DEFAULT_BLOCK: u32 = 0;
pub const DRIVER_BLOCK: u32 = 1;
pub const FIRST_BLOCK: u32 = 2;

/// Some cards have no block of uniforms with so many bytes. Every card reads them from storage.
pub fn is_large(uniforms: u32) -> bool {
    uniforms as usize > crate::limits::UNIFORM_BLOCK_SIZE
}

/// Bindings in [`STORAGE`]: buffers first, then the buffer with counters, then images.
pub const COUNTERS: u32 = (crate::limits::COMBINED_STORAGE_BLOCKS + crate::limits::IMAGE_UNIFORMS) as u32;
pub const FIRST_IMAGE: u32 = COUNTERS + 1;

/// Places in the block that the back end fills.
pub mod driver {
    /// Near and far end of the depth, their difference, and the number of samples.
    pub const DEPTH_RANGE: u32 = 0;
    /// Two divided by the size of the viewport, and the largest size of a point.
    pub const POINT: u32 = 16;
    /// The number of the instance, for points, whose vertices are instances for the card.
    pub const INSTANCE: u32 = 28;
    /// Four factors for the colors that [`Options::tinted`](super::Options::tinted) names.
    pub const TINT: u32 = 32;
    /// The layer of the target.
    pub const LAYER: u32 = 48;
    /// For each image, the number of texels of a buffer.
    pub const IMAGES: u32 = 64;
    /// For each sampler: its [`flags`], the lowest and the highest number of a level, the number of texels of a buffer, and the
    /// four numbers of the color of the border.
    pub const TEXTURES: u32 = IMAGES + 4 * crate::limits::IMAGE_UNIFORMS as u32;
    pub const TEXTURE_SIZE: u32 = 32;

    /// Bits of the first number of a sampler. Below them are four for each direction: 0 repeats, 1 stays at the edge, 2 goes
    /// back and forth, and 3 gives the border.
    pub mod flags {
        /// Smaller levels are used, and two of them are mixed.
        pub const MIPS: u32 = 12;
        pub const MIXES_MIPS: u32 = 13;
        pub const SMALL_IS_SMOOTH: u32 = 14;
        pub const LARGE_IS_SMOOTH: u32 = 15;
        /// Three bits: the test passes for a smaller, an equal and a larger reference.
        pub const COMPARES: u32 = 16;
    }

    pub fn size(samplers: usize) -> usize {
        (TEXTURES + TEXTURE_SIZE * samplers as u32) as usize
    }
}

/// The width of the picture that stands for the texels of a buffer.
pub const BUFFER_TEXTURE_WIDTH: u32 = 2048;

/// The location of `gl_PointCoord` on the way to the fragment shader, behind all others.
pub const POINT_LOCATION: u32 = 15;

const fn binding(group: u32, binding: u32) -> ResourceBinding {
    ResourceBinding { group, binding }
}

/// The two bindings of a sampler.
pub fn texture_binding(slot: u32) -> (ResourceBinding, ResourceBinding) {
    (binding(TEXTURES, slot * 2), binding(TEXTURES, slot * 2 + 1))
}

/// A part of the language that this file does not know, for the log of the program.
type Lowered<T> = Result<T, String>;

pub fn lower(linked: &Linked, stage: Stage, options: &Options) -> Lowered<Module> {
    if options.passed {
        return Ok(pass::build(linked, options.each_sample));
    }
    let shader = linked.shader(stage).ok_or("the program has no such shader")?;
    let code = shader.code.get(stage)?;
    module::Builder::new(linked, shader, &code, options).build()
}

#[cfg(test)]
mod tests;
