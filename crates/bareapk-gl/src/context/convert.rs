//! Words of OpenGL as the types of the back ends.

use super::fail;
use crate::api::Gl;
use crate::device::{BlendEquation, BlendFactor, Compare, StencilOp, Topology};
use crate::gl;

pub fn compare(v: u32) -> Gl<Compare> {
    Ok(match v {
        gl::NEVER => Compare::Never,
        gl::LESS => Compare::Less,
        gl::EQUAL => Compare::Equal,
        gl::LEQUAL => Compare::LessEqual,
        gl::GREATER => Compare::Greater,
        gl::NOTEQUAL => Compare::NotEqual,
        gl::GEQUAL => Compare::GreaterEqual,
        gl::ALWAYS => Compare::Always,
        _ => return fail(gl::INVALID_ENUM),
    })
}

pub fn compare_name(v: Compare) -> u32 {
    gl::NEVER + v as u32
}

const FACTORS: [(u32, BlendFactor); 15] = [
    (gl::ZERO, BlendFactor::Zero),
    (gl::ONE, BlendFactor::One),
    (gl::SRC_COLOR, BlendFactor::SrcColor),
    (gl::ONE_MINUS_SRC_COLOR, BlendFactor::OneMinusSrcColor),
    (gl::DST_COLOR, BlendFactor::DstColor),
    (gl::ONE_MINUS_DST_COLOR, BlendFactor::OneMinusDstColor),
    (gl::SRC_ALPHA, BlendFactor::SrcAlpha),
    (gl::ONE_MINUS_SRC_ALPHA, BlendFactor::OneMinusSrcAlpha),
    (gl::DST_ALPHA, BlendFactor::DstAlpha),
    (gl::ONE_MINUS_DST_ALPHA, BlendFactor::OneMinusDstAlpha),
    (gl::CONSTANT_COLOR, BlendFactor::Constant),
    (gl::ONE_MINUS_CONSTANT_COLOR, BlendFactor::OneMinusConstant),
    (gl::CONSTANT_ALPHA, BlendFactor::ConstantAlpha),
    (gl::ONE_MINUS_CONSTANT_ALPHA, BlendFactor::OneMinusConstantAlpha),
    (gl::SRC_ALPHA_SATURATE, BlendFactor::SrcAlphaSaturate),
];

pub fn factor(v: u32) -> Gl<BlendFactor> {
    FACTORS.iter().find(|f| f.0 == v).map_or(fail(gl::INVALID_ENUM), |f| Ok(f.1))
}

pub fn factor_name(v: BlendFactor) -> u32 {
    FACTORS.iter().find(|f| f.1 == v).map_or(0, |f| f.0)
}

const EQUATIONS: [(u32, BlendEquation); 5] = [
    (gl::FUNC_ADD, BlendEquation::Add),
    (gl::FUNC_SUBTRACT, BlendEquation::Subtract),
    (gl::FUNC_REVERSE_SUBTRACT, BlendEquation::ReverseSubtract),
    (gl::MIN, BlendEquation::Min),
    (gl::MAX, BlendEquation::Max),
];

pub fn equation(v: u32) -> Gl<BlendEquation> {
    EQUATIONS.iter().find(|f| f.0 == v).map_or(fail(gl::INVALID_ENUM), |f| Ok(f.1))
}

pub fn equation_name(v: BlendEquation) -> u32 {
    EQUATIONS.iter().find(|f| f.1 == v).map_or(0, |f| f.0)
}

const STENCIL: [(u32, StencilOp); 8] = [
    (gl::KEEP, StencilOp::Keep),
    (gl::ZERO, StencilOp::Zero),
    (gl::REPLACE, StencilOp::Replace),
    (gl::INCR, StencilOp::Increment),
    (gl::INCR_WRAP, StencilOp::IncrementWrap),
    (gl::DECR, StencilOp::Decrement),
    (gl::DECR_WRAP, StencilOp::DecrementWrap),
    (gl::INVERT, StencilOp::Invert),
];

pub fn stencil(v: u32) -> Gl<StencilOp> {
    STENCIL.iter().find(|f| f.0 == v).map_or(fail(gl::INVALID_ENUM), |f| Ok(f.1))
}

pub fn stencil_name(v: StencilOp) -> u32 {
    STENCIL.iter().find(|f| f.1 == v).map_or(0, |f| f.0)
}

pub fn topology(v: u32, patch: u8) -> Gl<Topology> {
    Ok(match v {
        gl::POINTS => Topology::Points,
        gl::LINES => Topology::Lines,
        gl::LINE_LOOP => Topology::LineLoop,
        gl::LINE_STRIP => Topology::LineStrip,
        gl::TRIANGLES => Topology::Triangles,
        gl::TRIANGLE_STRIP => Topology::TriangleStrip,
        gl::TRIANGLE_FAN => Topology::TriangleFan,
        gl::LINES_ADJACENCY => Topology::LinesAdjacency,
        gl::LINE_STRIP_ADJACENCY => Topology::LineStripAdjacency,
        gl::TRIANGLES_ADJACENCY => Topology::TrianglesAdjacency,
        gl::TRIANGLE_STRIP_ADJACENCY => Topology::TriangleStripAdjacency,
        gl::PATCHES => Topology::Patches(patch),
        _ => return fail(gl::INVALID_ENUM),
    })
}
