//! How pixels lie in memory, and which of these forms belongs to a format of OpenGL.

use crate::gl;

/// The form of the texels that a back end keeps.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    R8,
    Rg8,
    Rgba8,
    Srgba8,
    R8Snorm,
    Rg8Snorm,
    Rgba8Snorm,
    R8Uint,
    Rg8Uint,
    Rgba8Uint,
    R8Sint,
    Rg8Sint,
    Rgba8Sint,
    R16Uint,
    Rg16Uint,
    Rgba16Uint,
    R16Sint,
    Rg16Sint,
    Rgba16Sint,
    R16Float,
    Rg16Float,
    Rgba16Float,
    R32Uint,
    Rg32Uint,
    Rgba32Uint,
    R32Sint,
    Rg32Sint,
    Rgba32Sint,
    R32Float,
    Rg32Float,
    Rgba32Float,
    Rgb10a2,
    Rgb10a2Uint,
    Rg11b10Float,
    Rgb9e5,
    Depth16,
    /// 24 bits of depth, kept as a float.
    Depth32,
    /// Depth as a float, and 8 bits of stencil.
    Depth32Stencil8,
    Stencil8,
    /// Blocks of 4 x 4 or more texels, as the app gives them.
    Compressed(Compressed),
    /// The same with the curve of sRGB.
    CompressedSrgb(Compressed),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Compressed {
    Etc2Rgb,
    Etc2RgbA1,
    Etc2Rgba,
    EacR,
    EacRSigned,
    EacRg,
    EacRgSigned,
    Bc1,
    Bc2,
    Bc3,
    /// Width and height of a block.
    Astc(u8, u8),
    /// PVRTC with 2 and with 4 bits for a pixel. The colors of a pixel come from several blocks.
    Pvr2,
    Pvr4,
    /// ATC without alpha, with a plain one and with one between two values.
    Atc,
    AtcPlain,
    AtcMixed,
}

/// The type of the numbers that a shader gets.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Class {
    Float,
    Int,
    Uint,
    Depth,
    Stencil,
}

impl Format {
    /// Bytes of a texel. Compressed formats have none.
    pub fn bytes(self) -> usize {
        use Format as F;
        match self {
            F::R8 | F::R8Snorm | F::R8Uint | F::R8Sint | F::Stencil8 => 1,
            F::Rg8 | F::Rg8Snorm | F::Rg8Uint | F::Rg8Sint => 2,
            F::R16Uint | F::R16Sint | F::R16Float | F::Depth16 => 2,
            F::Rgba16Uint | F::Rgba16Sint | F::Rgba16Float => 8,
            F::Rg32Uint | F::Rg32Sint | F::Rg32Float | F::Depth32Stencil8 => 8,
            F::Rgba32Uint | F::Rgba32Sint | F::Rgba32Float => 16,
            F::Compressed(_) | F::CompressedSrgb(_) => 0,
            _ => 4,
        }
    }

    pub fn class(self) -> Class {
        use Format as F;
        match self {
            F::R8Uint | F::Rg8Uint | F::Rgba8Uint | F::R16Uint | F::Rg16Uint | F::Rgba16Uint => Class::Uint,
            F::R32Uint | F::Rg32Uint | F::Rgba32Uint | F::Rgb10a2Uint => Class::Uint,
            F::R8Sint | F::Rg8Sint | F::Rgba8Sint | F::R16Sint | F::Rg16Sint | F::Rgba16Sint => Class::Int,
            F::R32Sint | F::Rg32Sint | F::Rgba32Sint => Class::Int,
            F::Depth16 | F::Depth32 | F::Depth32Stencil8 => Class::Depth,
            F::Stencil8 => Class::Stencil,
            _ => Class::Float,
        }
    }

    /// The bits of the nearest numbers that a texel can have.
    pub fn held(self, color: [u32; 4]) -> [u32; 4] {
        use Format as F;
        let limited = |low: f32| color.map(|c| f32::from_bits(c).clamp(low, 1.0).to_bits());
        let whole = |bits: u32| {
            let most = |i: usize| if self == F::Rgb10a2Uint { [10, 10, 10, 2][i] } else { bits };
            std::array::from_fn(|i| match (self.class(), most(i)) {
                (_, 32) => color[i],
                (Class::Int, bits) => (color[i] as i32).clamp(-1 << (bits - 1), (1 << (bits - 1)) - 1) as u32,
                (_, bits) => color[i].min((1 << bits) - 1),
            })
        };
        match self {
            F::R8Snorm | F::Rg8Snorm | F::Rgba8Snorm => limited(-1.0),
            F::Compressed(Compressed::EacRSigned | Compressed::EacRgSigned) => limited(-1.0),
            F::R16Float | F::Rg16Float | F::Rgba16Float | F::R32Float | F::Rg32Float | F::Rgba32Float => {
                color
            }
            F::Depth32 | F::Depth32Stencil8 => color,
            F::Rg11b10Float | F::Rgb9e5 => color.map(|c| f32::from_bits(c).max(0.0).to_bits()),
            _ if matches!(self.class(), Class::Int | Class::Uint | Class::Stencil) => {
                whole((self.bytes() / self.components().max(1)) as u32 * 8)
            }
            _ => limited(0.0),
        }
    }

    /// Whether the numbers can be mixed with those beside them.
    pub fn is_filterable(self) -> bool {
        use Format as F;
        self.class() == Class::Float && !matches!(self, F::R32Float | F::Rg32Float | F::Rgba32Float)
    }

    pub fn is_srgb(self) -> bool {
        matches!(self, Self::Srgba8 | Self::CompressedSrgb(_))
    }

    /// The same bytes without the curve of sRGB.
    pub fn linear(self) -> Self {
        match self {
            Self::Srgba8 => Self::Rgba8,
            Self::CompressedSrgb(c) => Self::Compressed(c),
            other => other,
        }
    }

    /// The kind of the blocks, if the format has some.
    pub fn compressed(self) -> Option<Compressed> {
        match self {
            Self::Compressed(c) | Self::CompressedSrgb(c) => Some(c),
            _ => None,
        }
    }

    pub fn has_stencil(self) -> bool {
        matches!(self, Self::Depth32Stencil8 | Self::Stencil8)
    }

    pub fn has_depth(self) -> bool {
        self.class() == Class::Depth
    }

    /// How many numbers a texel has.
    pub fn components(self) -> usize {
        use Format as F;
        match self {
            F::Rg8 | F::Rg8Snorm | F::Rg8Uint | F::Rg8Sint | F::Rg16Uint | F::Rg16Sint | F::Rg16Float => 2,
            F::Rg32Uint | F::Rg32Sint | F::Rg32Float | F::Depth32Stencil8 => 2,
            F::Rg11b10Float | F::Rgb9e5 => 3,
            F::R8 | F::R8Snorm | F::R8Uint | F::R8Sint | F::R16Uint | F::R16Sint | F::R16Float => 1,
            F::R32Uint | F::R32Sint | F::R32Float | F::Depth16 | F::Depth32 | F::Stencil8 => 1,
            F::Compressed(Compressed::EacR | Compressed::EacRSigned) => 1,
            F::Compressed(Compressed::EacRg | Compressed::EacRgSigned) => 2,
            _ => 4,
        }
    }
}

impl Compressed {
    /// Width, height and bytes of a block.
    pub fn block(self) -> (usize, usize, usize) {
        match self {
            Self::Etc2Rgb | Self::Etc2RgbA1 | Self::EacR | Self::EacRSigned | Self::Bc1 => (4, 4, 8),
            Self::Pvr4 | Self::Atc => (4, 4, 8),
            Self::Pvr2 => (8, 4, 8),
            Self::Astc(w, h) => (w as usize, h as usize, 16),
            _ => (4, 4, 16),
        }
    }

    /// Bytes of a picture.
    pub fn size(self, width: usize, height: usize) -> usize {
        let (w, h, bytes) = self.block();
        // The smallest picture of PVRTC has four blocks.
        let least = if matches!(self, Self::Pvr2 | Self::Pvr4) && width * height > 0 { 2 } else { 0 };
        width.div_ceil(w).max(least) * height.div_ceil(h).max(least) * bytes
    }

    /// Whether a picture has only whole blocks. The levels below it can have others.
    pub fn fills(self, [width, height]: [u32; 2]) -> bool {
        let (w, h, _) = self.block();
        width.is_multiple_of(w as u32) && height.is_multiple_of(h as u32)
    }

    /// The form of the texels after unpacking.
    pub fn unpacked(self, srgb: bool) -> Format {
        match self {
            Self::EacR => Format::R16Float,
            Self::EacRSigned => Format::R16Float,
            Self::EacRg => Format::Rg16Float,
            Self::EacRgSigned => Format::Rg16Float,
            _ if srgb => Format::Srgba8,
            _ => Format::Rgba8,
        }
    }
}

/// Which components a format has for a program.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Base {
    Red,
    Rg,
    Rgb,
    Rgba,
    Luminance,
    Alpha,
    LuminanceAlpha,
    Depth,
    DepthStencil,
    Stencil,
}

/// A format of OpenGL for the texels in a texture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Internal {
    /// The number of OpenGL for it.
    pub name: u32,
    pub base: Base,
    pub format: Format,
    /// Compressed texels have this curve, too.
    pub srgb: bool,
    /// Bits of red, green, blue, alpha, depth and stencil.
    pub bits: [u8; 6],
    /// A framebuffer can have it.
    pub renderable: bool,
}

impl Internal {
    /// Its colors or depths are floating point numbers.
    pub fn is_float(&self) -> bool {
        use Format as F;
        matches!(
            self.format,
            F::R16Float | F::Rg16Float | F::Rgba16Float | F::R32Float | F::Rg32Float | F::Rgba32Float
        ) || matches!(self.format, F::Rg11b10Float | F::Rgb9e5)
            || matches!(self.name, gl::DEPTH_COMPONENT32F | gl::DEPTH32F_STENCIL8)
    }
}

const fn internal(name: u32, base: Base, format: Format, bits: [u8; 6], renderable: bool) -> Internal {
    Internal { name, base, format, srgb: matches!(format, Format::Srgba8), bits, renderable }
}

use Base as B;
use Format as F;

const PLAIN: &[Internal] = &[
    internal(gl::RGBA8, B::Rgba, F::Rgba8, [8, 8, 8, 8, 0, 0], true),
    internal(gl::RGB8, B::Rgb, F::Rgba8, [8, 8, 8, 0, 0, 0], true),
    internal(gl::RGB565, B::Rgb, F::Rgba8, [5, 6, 5, 0, 0, 0], true),
    internal(gl::RGBA4, B::Rgba, F::Rgba8, [4, 4, 4, 4, 0, 0], true),
    internal(gl::RGB5_A1, B::Rgba, F::Rgba8, [5, 5, 5, 1, 0, 0], true),
    internal(gl::SRGB8_ALPHA8, B::Rgba, F::Srgba8, [8, 8, 8, 8, 0, 0], true),
    internal(gl::SRGB8, B::Rgb, F::Srgba8, [8, 8, 8, 0, 0, 0], false),
    internal(gl::R8, B::Red, F::R8, [8, 0, 0, 0, 0, 0], true),
    internal(gl::RG8, B::Rg, F::Rg8, [8, 8, 0, 0, 0, 0], true),
    internal(gl::R8_SNORM, B::Red, F::R8Snorm, [8, 0, 0, 0, 0, 0], false),
    internal(gl::RG8_SNORM, B::Rg, F::Rg8Snorm, [8, 8, 0, 0, 0, 0], false),
    internal(gl::RGB8_SNORM, B::Rgb, F::Rgba8Snorm, [8, 8, 8, 0, 0, 0], false),
    internal(gl::RGBA8_SNORM, B::Rgba, F::Rgba8Snorm, [8, 8, 8, 8, 0, 0], false),
    internal(gl::RGB10_A2, B::Rgba, F::Rgb10a2, [10, 10, 10, 2, 0, 0], true),
    internal(gl::RGB10_EXT, B::Rgb, F::Rgb10a2, [10, 10, 10, 0, 0, 0], false),
    internal(gl::RGB10_A2UI, B::Rgba, F::Rgb10a2Uint, [10, 10, 10, 2, 0, 0], true),
    internal(gl::R11F_G11F_B10F, B::Rgb, F::Rg11b10Float, [11, 11, 10, 0, 0, 0], true),
    internal(gl::RGB9_E5, B::Rgb, F::Rgb9e5, [9, 9, 9, 0, 0, 0], false),
    internal(gl::R16F, B::Red, F::R16Float, [16, 0, 0, 0, 0, 0], true),
    internal(gl::RG16F, B::Rg, F::Rg16Float, [16, 16, 0, 0, 0, 0], true),
    internal(gl::RGB16F, B::Rgb, F::Rgba16Float, [16, 16, 16, 0, 0, 0], true),
    internal(gl::RGBA16F, B::Rgba, F::Rgba16Float, [16, 16, 16, 16, 0, 0], true),
    internal(gl::R32F, B::Red, F::R32Float, [32, 0, 0, 0, 0, 0], true),
    internal(gl::RG32F, B::Rg, F::Rg32Float, [32, 32, 0, 0, 0, 0], true),
    internal(gl::RGB32F, B::Rgb, F::Rgba32Float, [32, 32, 32, 0, 0, 0], false),
    internal(gl::RGBA32F, B::Rgba, F::Rgba32Float, [32, 32, 32, 32, 0, 0], true),
    internal(gl::R8UI, B::Red, F::R8Uint, [8, 0, 0, 0, 0, 0], true),
    internal(gl::RG8UI, B::Rg, F::Rg8Uint, [8, 8, 0, 0, 0, 0], true),
    internal(gl::RGB8UI, B::Rgb, F::Rgba8Uint, [8, 8, 8, 0, 0, 0], false),
    internal(gl::RGBA8UI, B::Rgba, F::Rgba8Uint, [8, 8, 8, 8, 0, 0], true),
    internal(gl::R8I, B::Red, F::R8Sint, [8, 0, 0, 0, 0, 0], true),
    internal(gl::RG8I, B::Rg, F::Rg8Sint, [8, 8, 0, 0, 0, 0], true),
    internal(gl::RGB8I, B::Rgb, F::Rgba8Sint, [8, 8, 8, 0, 0, 0], false),
    internal(gl::RGBA8I, B::Rgba, F::Rgba8Sint, [8, 8, 8, 8, 0, 0], true),
    internal(gl::R16UI, B::Red, F::R16Uint, [16, 0, 0, 0, 0, 0], true),
    internal(gl::RG16UI, B::Rg, F::Rg16Uint, [16, 16, 0, 0, 0, 0], true),
    internal(gl::RGB16UI, B::Rgb, F::Rgba16Uint, [16, 16, 16, 0, 0, 0], false),
    internal(gl::RGBA16UI, B::Rgba, F::Rgba16Uint, [16, 16, 16, 16, 0, 0], true),
    internal(gl::R16I, B::Red, F::R16Sint, [16, 0, 0, 0, 0, 0], true),
    internal(gl::RG16I, B::Rg, F::Rg16Sint, [16, 16, 0, 0, 0, 0], true),
    internal(gl::RGB16I, B::Rgb, F::Rgba16Sint, [16, 16, 16, 0, 0, 0], false),
    internal(gl::RGBA16I, B::Rgba, F::Rgba16Sint, [16, 16, 16, 16, 0, 0], true),
    internal(gl::R32UI, B::Red, F::R32Uint, [32, 0, 0, 0, 0, 0], true),
    internal(gl::RG32UI, B::Rg, F::Rg32Uint, [32, 32, 0, 0, 0, 0], true),
    internal(gl::RGB32UI, B::Rgb, F::Rgba32Uint, [32, 32, 32, 0, 0, 0], false),
    internal(gl::RGBA32UI, B::Rgba, F::Rgba32Uint, [32, 32, 32, 32, 0, 0], true),
    internal(gl::R32I, B::Red, F::R32Sint, [32, 0, 0, 0, 0, 0], true),
    internal(gl::RG32I, B::Rg, F::Rg32Sint, [32, 32, 0, 0, 0, 0], true),
    internal(gl::RGB32I, B::Rgb, F::Rgba32Sint, [32, 32, 32, 0, 0, 0], false),
    internal(gl::RGBA32I, B::Rgba, F::Rgba32Sint, [32, 32, 32, 32, 0, 0], true),
    internal(gl::LUMINANCE8_OES, B::Luminance, F::R8, [0, 0, 0, 0, 0, 0], false),
    internal(gl::ALPHA8_OES, B::Alpha, F::R8, [0, 0, 0, 8, 0, 0], false),
    internal(gl::LUMINANCE8_ALPHA8_OES, B::LuminanceAlpha, F::Rg8, [0, 0, 0, 8, 0, 0], false),
    internal(gl::LUMINANCE16F_EXT, B::Luminance, F::R16Float, [0; 6], false),
    internal(gl::ALPHA16F_EXT, B::Alpha, F::R16Float, [0, 0, 0, 16, 0, 0], false),
    internal(gl::LUMINANCE_ALPHA16F_EXT, B::LuminanceAlpha, F::Rg16Float, [0, 0, 0, 16, 0, 0], false),
    internal(gl::LUMINANCE32F_EXT, B::Luminance, F::R32Float, [0; 6], false),
    internal(gl::ALPHA32F_EXT, B::Alpha, F::R32Float, [0, 0, 0, 32, 0, 0], false),
    internal(gl::LUMINANCE_ALPHA32F_EXT, B::LuminanceAlpha, F::Rg32Float, [0, 0, 0, 32, 0, 0], false),
    internal(gl::BGRA8_EXT, B::Rgba, F::Rgba8, [8, 8, 8, 8, 0, 0], true),
    internal(gl::DEPTH_COMPONENT16, B::Depth, F::Depth16, [0, 0, 0, 0, 16, 0], true),
    internal(gl::DEPTH_COMPONENT24, B::Depth, F::Depth32, [0, 0, 0, 0, 24, 0], true),
    internal(gl::DEPTH_COMPONENT32_OES, B::Depth, F::Depth32, [0, 0, 0, 0, 32, 0], true),
    internal(gl::DEPTH_COMPONENT32F, B::Depth, F::Depth32, [0, 0, 0, 0, 32, 0], true),
    internal(gl::DEPTH24_STENCIL8, B::DepthStencil, F::Depth32Stencil8, [0, 0, 0, 0, 24, 8], true),
    internal(gl::DEPTH32F_STENCIL8, B::DepthStencil, F::Depth32Stencil8, [0, 0, 0, 0, 32, 8], true),
    internal(gl::STENCIL_INDEX8, B::Stencil, F::Stencil8, [0, 0, 0, 0, 0, 8], true),
];

/// Sides of the blocks of ASTC, in the order of their numbers.
pub const ASTC_BLOCKS: [(u8, u8); 14] = [
    (4, 4),
    (5, 4),
    (5, 5),
    (6, 5),
    (6, 6),
    (8, 5),
    (8, 6),
    (8, 8),
    (10, 5),
    (10, 6),
    (10, 8),
    (10, 10),
    (12, 10),
    (12, 12),
];

fn compressed(name: u32) -> Option<Internal> {
    use Compressed as C;
    let astc = |first: u32| {
        let i = name.checked_sub(first)? as usize;
        ASTC_BLOCKS.get(i).map(|(w, h)| C::Astc(*w, *h))
    };
    let (kind, base, srgb) = if let Some(c) = astc(gl::COMPRESSED_RGBA_ASTC_4x4_KHR) {
        (c, B::Rgba, false)
    } else if let Some(c) = astc(gl::COMPRESSED_SRGB8_ALPHA8_ASTC_4x4_KHR) {
        (c, B::Rgba, true)
    } else {
        match name {
            gl::ETC1_RGB8_OES | gl::COMPRESSED_RGB8_ETC2 => (C::Etc2Rgb, B::Rgb, false),
            gl::COMPRESSED_SRGB8_ETC2 => (C::Etc2Rgb, B::Rgb, true),
            gl::COMPRESSED_RGB8_PUNCHTHROUGH_ALPHA1_ETC2 => (C::Etc2RgbA1, B::Rgba, false),
            gl::COMPRESSED_SRGB8_PUNCHTHROUGH_ALPHA1_ETC2 => (C::Etc2RgbA1, B::Rgba, true),
            gl::COMPRESSED_RGBA8_ETC2_EAC => (C::Etc2Rgba, B::Rgba, false),
            gl::COMPRESSED_SRGB8_ALPHA8_ETC2_EAC => (C::Etc2Rgba, B::Rgba, true),
            gl::COMPRESSED_R11_EAC => (C::EacR, B::Red, false),
            gl::COMPRESSED_SIGNED_R11_EAC => (C::EacRSigned, B::Red, false),
            gl::COMPRESSED_RG11_EAC => (C::EacRg, B::Rg, false),
            gl::COMPRESSED_SIGNED_RG11_EAC => (C::EacRgSigned, B::Rg, false),
            gl::COMPRESSED_RGB_S3TC_DXT1_EXT => (C::Bc1, B::Rgb, false),
            gl::COMPRESSED_RGBA_S3TC_DXT1_EXT => (C::Bc1, B::Rgba, false),
            gl::COMPRESSED_RGBA_S3TC_DXT3_EXT => (C::Bc2, B::Rgba, false),
            gl::COMPRESSED_RGBA_S3TC_DXT5_EXT => (C::Bc3, B::Rgba, false),
            gl::COMPRESSED_SRGB_S3TC_DXT1_EXT => (C::Bc1, B::Rgb, true),
            gl::COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT => (C::Bc1, B::Rgba, true),
            gl::COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT => (C::Bc2, B::Rgba, true),
            gl::COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT => (C::Bc3, B::Rgba, true),
            gl::COMPRESSED_RGB_PVRTC_4BPPV1_IMG => (C::Pvr4, B::Rgb, false),
            gl::COMPRESSED_RGB_PVRTC_2BPPV1_IMG => (C::Pvr2, B::Rgb, false),
            gl::COMPRESSED_RGBA_PVRTC_4BPPV1_IMG => (C::Pvr4, B::Rgba, false),
            gl::COMPRESSED_RGBA_PVRTC_2BPPV1_IMG => (C::Pvr2, B::Rgba, false),
            gl::COMPRESSED_SRGB_PVRTC_4BPPV1_EXT => (C::Pvr4, B::Rgb, true),
            gl::COMPRESSED_SRGB_PVRTC_2BPPV1_EXT => (C::Pvr2, B::Rgb, true),
            gl::COMPRESSED_SRGB_ALPHA_PVRTC_4BPPV1_EXT => (C::Pvr4, B::Rgba, true),
            gl::COMPRESSED_SRGB_ALPHA_PVRTC_2BPPV1_EXT => (C::Pvr2, B::Rgba, true),
            gl::ATC_RGB_AMD => (C::Atc, B::Rgb, false),
            gl::ATC_RGBA_EXPLICIT_ALPHA_AMD => (C::AtcPlain, B::Rgba, false),
            gl::ATC_RGBA_INTERPOLATED_ALPHA_AMD => (C::AtcMixed, B::Rgba, false),
            _ => return None,
        }
    };
    let bits = match base {
        B::Red => [11, 0, 0, 0, 0, 0],
        B::Rg => [11, 11, 0, 0, 0, 0],
        B::Rgb => [8, 8, 8, 0, 0, 0],
        _ => [8, 8, 8, 8, 0, 0],
    };
    Some(Internal {
        name,
        base,
        format: if srgb { Format::CompressedSrgb(kind) } else { Format::Compressed(kind) },
        srgb,
        bits,
        renderable: false,
    })
}

/// Finds a format by its number.
pub fn find(name: u32) -> Option<Internal> {
    PLAIN.iter().find(|i| i.name == name).copied().or_else(|| compressed(name))
}

/// The formats that a program can ask for with `GL_COMPRESSED_TEXTURE_FORMATS`.
pub fn compressed_formats() -> Vec<u32> {
    let mut out = vec![
        gl::ETC1_RGB8_OES,
        gl::COMPRESSED_R11_EAC,
        gl::COMPRESSED_SIGNED_R11_EAC,
        gl::COMPRESSED_RG11_EAC,
        gl::COMPRESSED_SIGNED_RG11_EAC,
        gl::COMPRESSED_RGB8_ETC2,
        gl::COMPRESSED_SRGB8_ETC2,
        gl::COMPRESSED_RGB8_PUNCHTHROUGH_ALPHA1_ETC2,
        gl::COMPRESSED_SRGB8_PUNCHTHROUGH_ALPHA1_ETC2,
        gl::COMPRESSED_RGBA8_ETC2_EAC,
        gl::COMPRESSED_SRGB8_ALPHA8_ETC2_EAC,
        gl::COMPRESSED_RGB_S3TC_DXT1_EXT,
        gl::COMPRESSED_RGBA_S3TC_DXT1_EXT,
        gl::COMPRESSED_RGBA_S3TC_DXT3_EXT,
        gl::COMPRESSED_RGBA_S3TC_DXT5_EXT,
    ];
    let count = ASTC_BLOCKS.len() as u32;
    out.extend((0..count).map(|i| gl::COMPRESSED_RGBA_ASTC_4x4_KHR + i));
    out.extend((0..count).map(|i| gl::COMPRESSED_SRGB8_ALPHA8_ASTC_4x4_KHR + i));
    out
}

/// Those that only the card of a phone names, by the extension that brings them.
pub fn more_compressed_formats(extension: &str) -> &'static [u32] {
    match extension {
        "GL_IMG_texture_compression_pvrtc" => &[
            gl::COMPRESSED_RGB_PVRTC_4BPPV1_IMG,
            gl::COMPRESSED_RGB_PVRTC_2BPPV1_IMG,
            gl::COMPRESSED_RGBA_PVRTC_4BPPV1_IMG,
            gl::COMPRESSED_RGBA_PVRTC_2BPPV1_IMG,
        ],
        "GL_AMD_compressed_ATC_texture" => {
            &[gl::ATC_RGB_AMD, gl::ATC_RGBA_EXPLICIT_ALPHA_AMD, gl::ATC_RGBA_INTERPOLATED_ALPHA_AMD]
        }
        _ => &[],
    }
}

/// The sized format for the old form of `glTexImage2D`, where the format of the data is that of the texture.
pub fn unsized_format(format: u32, ty: u32) -> Option<Internal> {
    let half = ty == gl::HALF_FLOAT || ty == gl::HALF_FLOAT_OES;
    let float = ty == gl::FLOAT;
    let name = match (format, ty) {
        (gl::RGBA, gl::UNSIGNED_BYTE) => gl::RGBA8,
        (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4) => gl::RGBA4,
        (gl::RGBA, gl::UNSIGNED_SHORT_5_5_5_1) => gl::RGB5_A1,
        (gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV) => gl::RGB10_A2,
        (gl::RGBA, _) if half => gl::RGBA16F,
        (gl::RGBA, _) if float => gl::RGBA32F,
        (gl::RGB, gl::UNSIGNED_BYTE) => gl::RGB8,
        (gl::RGB, gl::UNSIGNED_INT_2_10_10_10_REV) => gl::RGB10_EXT,
        (gl::RGB, gl::UNSIGNED_SHORT_5_6_5) => gl::RGB565,
        (gl::RGB, _) if half => gl::RGB16F,
        (gl::RGB, _) if float => gl::RGB32F,
        (gl::LUMINANCE, gl::UNSIGNED_BYTE) => gl::LUMINANCE8_OES,
        (gl::LUMINANCE, _) if half => gl::LUMINANCE16F_EXT,
        (gl::LUMINANCE, _) if float => gl::LUMINANCE32F_EXT,
        (gl::ALPHA, gl::UNSIGNED_BYTE) => gl::ALPHA8_OES,
        (gl::ALPHA, _) if half => gl::ALPHA16F_EXT,
        (gl::ALPHA, _) if float => gl::ALPHA32F_EXT,
        (gl::LUMINANCE_ALPHA, gl::UNSIGNED_BYTE) => gl::LUMINANCE8_ALPHA8_OES,
        (gl::LUMINANCE_ALPHA, _) if half => gl::LUMINANCE_ALPHA16F_EXT,
        (gl::LUMINANCE_ALPHA, _) if float => gl::LUMINANCE_ALPHA32F_EXT,
        (gl::BGRA_EXT, gl::UNSIGNED_BYTE) => gl::BGRA8_EXT,
        (gl::RED, gl::UNSIGNED_BYTE) => gl::R8,
        (gl::RG, gl::UNSIGNED_BYTE) => gl::RG8,
        (gl::RED, _) if half => gl::R16F,
        (gl::RED, _) if float => gl::R32F,
        (gl::RG, _) if half => gl::RG16F,
        (gl::RG, _) if float => gl::RG32F,
        (gl::SRGB_EXT, gl::UNSIGNED_BYTE) => gl::SRGB8,
        (gl::SRGB_ALPHA_EXT, gl::UNSIGNED_BYTE) => gl::SRGB8_ALPHA8,
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT) => gl::DEPTH_COMPONENT16,
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_INT) => gl::DEPTH_COMPONENT24,
        (gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8) => gl::DEPTH24_STENCIL8,
        _ => return None,
    };
    find(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_found_once() {
        for (i, a) in PLAIN.iter().enumerate() {
            assert!(PLAIN[i + 1..].iter().all(|b| b.name != a.name), "{:#x}", a.name);
            assert_eq!(find(a.name), Some(*a));
        }
        for name in compressed_formats() {
            assert!(find(name).is_some_and(|i| i.format.compressed().is_some()), "{name:#x}");
        }
        assert_eq!(find(0x93b0).unwrap().format, Format::Compressed(Compressed::Astc(4, 4)));
        assert_eq!(find(0x93dd).unwrap().format, Format::CompressedSrgb(Compressed::Astc(12, 12)));
        assert_eq!(find(1), None);
        assert_eq!(Compressed::Etc2Rgba.size(5, 4), 32);
    }
}
