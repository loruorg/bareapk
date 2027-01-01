//! Formats and settings in the words of `wgpu`.

use wgpu::TextureFormat as T;

use crate::device::{
    Blend, BlendEquation, BlendFactor, Channel, Compare, Element, Filter, Kind, Number, StencilOp, Topology,
    Wrap,
};
use crate::pixels::format::{Compressed, Format as F};

pub fn texture(f: F, features: wgpu::Features) -> T {
    match f {
        F::R8 => T::R8Unorm,
        F::Rg8 => T::Rg8Unorm,
        F::Rgba8 => T::Rgba8Unorm,
        F::Srgba8 => T::Rgba8UnormSrgb,
        F::R8Snorm => T::R8Snorm,
        F::Rg8Snorm => T::Rg8Snorm,
        F::Rgba8Snorm => T::Rgba8Snorm,
        F::R8Uint => T::R8Uint,
        F::Rg8Uint => T::Rg8Uint,
        F::Rgba8Uint => T::Rgba8Uint,
        F::R8Sint => T::R8Sint,
        F::Rg8Sint => T::Rg8Sint,
        F::Rgba8Sint => T::Rgba8Sint,
        F::R16Uint => T::R16Uint,
        F::Rg16Uint => T::Rg16Uint,
        F::Rgba16Uint => T::Rgba16Uint,
        F::R16Sint => T::R16Sint,
        F::Rg16Sint => T::Rg16Sint,
        F::Rgba16Sint => T::Rgba16Sint,
        F::R16Float => T::R16Float,
        F::Rg16Float => T::Rg16Float,
        F::Rgba16Float => T::Rgba16Float,
        F::R32Uint => T::R32Uint,
        F::Rg32Uint => T::Rg32Uint,
        F::Rgba32Uint => T::Rgba32Uint,
        F::R32Sint => T::R32Sint,
        F::Rg32Sint => T::Rg32Sint,
        F::Rgba32Sint => T::Rgba32Sint,
        F::R32Float => T::R32Float,
        F::Rg32Float => T::Rg32Float,
        F::Rgba32Float => T::Rgba32Float,
        F::Rgb10a2 => T::Rgb10a2Unorm,
        F::Rgb10a2Uint => T::Rgb10a2Uint,
        F::Rg11b10Float => T::Rg11b10Ufloat,
        F::Rgb9e5 => T::Rgb9e5Ufloat,
        F::Depth16 => T::Depth16Unorm,
        F::Depth32 => T::Depth32Float,
        F::Depth32Stencil8 if features.contains(wgpu::Features::DEPTH32FLOAT_STENCIL8) => {
            T::Depth32FloatStencil8
        }
        F::Depth32Stencil8 => T::Depth24PlusStencil8,
        F::Stencil8 => T::Stencil8,
        F::Compressed(c) => compressed(c, false),
        F::CompressedSrgb(c) => compressed(c, true),
    }
}

fn compressed(c: Compressed, srgb: bool) -> T {
    match (c, srgb) {
        (Compressed::Etc2Rgb, false) => T::Etc2Rgb8Unorm,
        (Compressed::Etc2Rgb, true) => T::Etc2Rgb8UnormSrgb,
        (Compressed::Etc2RgbA1, false) => T::Etc2Rgb8A1Unorm,
        (Compressed::Etc2RgbA1, true) => T::Etc2Rgb8A1UnormSrgb,
        (Compressed::Etc2Rgba, false) => T::Etc2Rgba8Unorm,
        (Compressed::Etc2Rgba, true) => T::Etc2Rgba8UnormSrgb,
        (Compressed::EacR, _) => T::EacR11Unorm,
        (Compressed::EacRSigned, _) => T::EacR11Snorm,
        (Compressed::EacRg, _) => T::EacRg11Unorm,
        (Compressed::EacRgSigned, _) => T::EacRg11Snorm,
        (Compressed::Bc1, false) => T::Bc1RgbaUnorm,
        (Compressed::Bc1, true) => T::Bc1RgbaUnormSrgb,
        (Compressed::Bc2, false) => T::Bc2RgbaUnorm,
        (Compressed::Bc2, true) => T::Bc2RgbaUnormSrgb,
        (Compressed::Bc3, false) => T::Bc3RgbaUnorm,
        (Compressed::Bc3, true) => T::Bc3RgbaUnormSrgb,
        (Compressed::Astc(w, h), srgb) => {
            use wgpu::AstcBlock as B;
            let block = match (w, h) {
                (4, 4) => B::B4x4,
                (5, 4) => B::B5x4,
                (5, 5) => B::B5x5,
                (6, 5) => B::B6x5,
                (6, 6) => B::B6x6,
                (8, 5) => B::B8x5,
                (8, 6) => B::B8x6,
                (8, 8) => B::B8x8,
                (10, 5) => B::B10x5,
                (10, 6) => B::B10x6,
                (10, 8) => B::B10x8,
                (10, 10) => B::B10x10,
                (12, 10) => B::B12x10,
                _ => B::B12x12,
            };
            let channel = if srgb { wgpu::AstcChannel::UnormSrgb } else { wgpu::AstcChannel::Unorm };
            T::Astc { block, channel }
        }
        // They are unpacked before a picture is made.
        (Compressed::Pvr2 | Compressed::Pvr4, _) => T::Rgba8Unorm,
        (Compressed::Atc | Compressed::AtcPlain | Compressed::AtcMixed, _) => T::Rgba8Unorm,
    }
}

/// The feature that a compressed format needs. None when no card of a computer has the format.
pub fn feature(c: Compressed) -> Option<wgpu::Features> {
    Some(match c {
        Compressed::Bc1 | Compressed::Bc2 | Compressed::Bc3 => wgpu::Features::TEXTURE_COMPRESSION_BC,
        Compressed::Astc(..) => wgpu::Features::TEXTURE_COMPRESSION_ASTC,
        Compressed::Pvr2 | Compressed::Pvr4 => return None,
        Compressed::Atc | Compressed::AtcPlain | Compressed::AtcMixed => return None,
        _ => wgpu::Features::TEXTURE_COMPRESSION_ETC2,
    })
}

pub fn view_dimension(kind: Kind) -> wgpu::TextureViewDimension {
    match kind {
        Kind::D2 => wgpu::TextureViewDimension::D2,
        Kind::D2Array => wgpu::TextureViewDimension::D2Array,
        Kind::D3 => wgpu::TextureViewDimension::D3,
        Kind::Cube => wgpu::TextureViewDimension::Cube,
        Kind::CubeArray => wgpu::TextureViewDimension::CubeArray,
    }
}

pub fn compare(c: Compare) -> wgpu::CompareFunction {
    use wgpu::CompareFunction as W;
    match c {
        Compare::Never => W::Never,
        Compare::Less => W::Less,
        Compare::Equal => W::Equal,
        Compare::LessEqual => W::LessEqual,
        Compare::Greater => W::Greater,
        Compare::NotEqual => W::NotEqual,
        Compare::GreaterEqual => W::GreaterEqual,
        Compare::Always => W::Always,
    }
}

pub fn stencil(op: StencilOp) -> wgpu::StencilOperation {
    use wgpu::StencilOperation as W;
    match op {
        StencilOp::Keep => W::Keep,
        StencilOp::Zero => W::Zero,
        StencilOp::Replace => W::Replace,
        StencilOp::Increment => W::IncrementClamp,
        StencilOp::IncrementWrap => W::IncrementWrap,
        StencilOp::Decrement => W::DecrementClamp,
        StencilOp::DecrementWrap => W::DecrementWrap,
        StencilOp::Invert => W::Invert,
    }
}

/// `no_alpha` is for pictures whose alpha is always 1.
pub fn blend_factor(f: BlendFactor, no_alpha: bool) -> wgpu::BlendFactor {
    use wgpu::BlendFactor as W;
    match f {
        BlendFactor::Zero => W::Zero,
        BlendFactor::One => W::One,
        BlendFactor::SrcColor => W::Src,
        BlendFactor::OneMinusSrcColor => W::OneMinusSrc,
        BlendFactor::DstColor => W::Dst,
        BlendFactor::OneMinusDstColor => W::OneMinusDst,
        BlendFactor::SrcAlpha => W::SrcAlpha,
        BlendFactor::OneMinusSrcAlpha => W::OneMinusSrcAlpha,
        BlendFactor::DstAlpha if no_alpha => W::One,
        BlendFactor::DstAlpha => W::DstAlpha,
        BlendFactor::OneMinusDstAlpha if no_alpha => W::Zero,
        BlendFactor::OneMinusDstAlpha => W::OneMinusDstAlpha,
        BlendFactor::Constant | BlendFactor::ConstantAlpha => W::Constant,
        BlendFactor::OneMinusConstant | BlendFactor::OneMinusConstantAlpha => W::OneMinusConstant,
        // The smaller one of the alpha of the source and what is left of the target.
        BlendFactor::SrcAlphaSaturate if no_alpha => W::Zero,
        BlendFactor::SrcAlphaSaturate => W::SrcAlphaSaturated,
    }
}

/// The card knows one constant for red, green and blue: the color or its alpha. When a blend wants both, the shader multiplies
/// its color by the second result, and the card does the first one.
pub fn one_constant(b: &Blend) -> Option<(Blend, BlendFactor)> {
    let [source, target] = [b.source[0], b.target[0]];
    let both = source.is_constant_color() && target.is_constant_alpha()
        || source.is_constant_alpha() && target.is_constant_color();
    let has_factors = !matches!(b.equation[0], BlendEquation::Min | BlendEquation::Max);
    (both && has_factors).then(|| (Blend { source: [BlendFactor::One, b.source[1]], ..*b }, source))
}

/// The numbers for a factor that the shader has taken over.
pub fn tint(factor: BlendFactor, constant: [f32; 4]) -> [f32; 4] {
    let [r, g, b, a] = constant;
    let [r, g, b] = if factor.is_constant_alpha() { [a; 3] } else { [r, g, b] };
    let turns = matches!(factor, BlendFactor::OneMinusConstant | BlendFactor::OneMinusConstantAlpha);
    let [r, g, b] = [r, g, b].map(|v| if turns { 1.0 - v } else { v });
    [r, g, b, 1.0]
}

/// Whether the numbers of a color lie between 0 and 1.
pub fn has_limit(f: F) -> bool {
    matches!(f, F::R8 | F::Rg8 | F::Rgba8 | F::Srgba8 | F::Rgb10a2)
}

pub fn blend_equation(e: BlendEquation) -> wgpu::BlendOperation {
    use wgpu::BlendOperation as W;
    match e {
        BlendEquation::Add => W::Add,
        BlendEquation::Subtract => W::Subtract,
        BlendEquation::ReverseSubtract => W::ReverseSubtract,
        BlendEquation::Min => W::Min,
        BlendEquation::Max => W::Max,
    }
}

pub fn wrap(w: Wrap, border: bool) -> wgpu::AddressMode {
    match w {
        Wrap::Repeat => wgpu::AddressMode::Repeat,
        Wrap::Mirror => wgpu::AddressMode::MirrorRepeat,
        Wrap::Border if border => wgpu::AddressMode::ClampToBorder,
        // Without the feature the edge is the nearest thing.
        Wrap::Clamp | Wrap::Border | Wrap::MirrorOnce => wgpu::AddressMode::ClampToEdge,
    }
}

pub fn filter(f: Filter) -> wgpu::FilterMode {
    match f {
        Filter::Nearest => wgpu::FilterMode::Nearest,
        Filter::Linear => wgpu::FilterMode::Linear,
    }
}

pub fn swizzle(order: [Channel; 4]) -> wgpu::TextureComponentSwizzle {
    use wgpu::ComponentSwizzle as W;
    let [r, g, b, a] = order.map(|c| match c {
        Channel::R => W::R,
        Channel::G => W::G,
        Channel::B => W::B,
        Channel::A => W::A,
        Channel::Zero => W::Zero,
        Channel::One => W::One,
    });
    wgpu::TextureComponentSwizzle { r, g, b, a }
}

/// Primitives that the card draws from their vertices as they are.
pub fn topology(t: Topology) -> Option<wgpu::PrimitiveTopology> {
    Some(match t {
        Topology::Lines => wgpu::PrimitiveTopology::LineList,
        Topology::LineStrip => wgpu::PrimitiveTopology::LineStrip,
        Topology::Triangles => wgpu::PrimitiveTopology::TriangleList,
        Topology::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
        _ => return None,
    })
}

/// How the card reads an attribute. `scaled` tells that the shader makes floats from whole numbers. None when the numbers
/// must be converted first.
pub fn vertex(e: Element) -> Option<(wgpu::VertexFormat, bool)> {
    use wgpu::VertexFormat as V;
    let n = e.count;
    let whole = !e.normalized;
    let scaled = whole && !e.integer;
    let format = match (e.number, n) {
        (Number::F32, 1) => return Some((V::Float32, false)),
        (Number::F32, 2) => return Some((V::Float32x2, false)),
        (Number::F32, 3) => return Some((V::Float32x3, false)),
        (Number::F32, _) => return Some((V::Float32x4, false)),
        (Number::F16, 1) => return Some((V::Float16, false)),
        (Number::F16, 2) => return Some((V::Float16x2, false)),
        (Number::F16, 4) => return Some((V::Float16x4, false)),
        (Number::U2101010, _) if e.normalized => return Some((V::Unorm10_10_10_2, false)),
        (Number::U8, 1) if whole => V::Uint8,
        (Number::U8, 2) if whole => V::Uint8x2,
        (Number::U8, 4) if whole => V::Uint8x4,
        (Number::U8, 1) => V::Unorm8,
        (Number::U8, 2) => V::Unorm8x2,
        (Number::U8, 4) => V::Unorm8x4,
        (Number::I8, 1) if whole => V::Sint8,
        (Number::I8, 2) if whole => V::Sint8x2,
        (Number::I8, 4) if whole => V::Sint8x4,
        (Number::I8, 1) => V::Snorm8,
        (Number::I8, 2) => V::Snorm8x2,
        (Number::I8, 4) => V::Snorm8x4,
        (Number::U16, 1) if whole => V::Uint16,
        (Number::U16, 2) if whole => V::Uint16x2,
        (Number::U16, 4) if whole => V::Uint16x4,
        (Number::U16, 1) => V::Unorm16,
        (Number::U16, 2) => V::Unorm16x2,
        (Number::U16, 4) => V::Unorm16x4,
        (Number::I16, 1) if whole => V::Sint16,
        (Number::I16, 2) if whole => V::Sint16x2,
        (Number::I16, 4) if whole => V::Sint16x4,
        (Number::I16, 1) => V::Snorm16,
        (Number::I16, 2) => V::Snorm16x2,
        (Number::I16, 4) => V::Snorm16x4,
        (Number::I32, 1) if whole => V::Sint32,
        (Number::I32, 2) if whole => V::Sint32x2,
        (Number::I32, 3) if whole => V::Sint32x3,
        (Number::I32, 4) if whole => V::Sint32x4,
        (Number::U32, 1) if whole => V::Uint32,
        (Number::U32, 2) if whole => V::Uint32x2,
        (Number::U32, 3) if whole => V::Uint32x3,
        (Number::U32, 4) if whole => V::Uint32x4,
        _ => return None,
    };
    Some((format, scaled))
}
