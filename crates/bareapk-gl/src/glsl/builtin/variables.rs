//! `gl_Position`, `gl_MaxDrawBuffers` and the like.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Scope;
use crate::glsl::Stage;
use crate::glsl::tree::Storage;
use crate::glsl::types::{Member, Precision, Scalar, Struct, Type};
use crate::limits;

/// Variables that have a meaning of their own.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Variable {
    Position,
    PointSize,
    VertexId,
    InstanceId,
    FragCoord,
    FrontFacing,
    PointCoord,
    FragColor,
    FragData,
    FragDepth,
    /// What the framebuffer has already.
    LastFragData,
    SampleId,
    SamplePosition,
    SampleMaskIn,
    SampleMask,
    NumSamples,
    HelperInvocation,
    NumWorkGroups,
    WorkGroupSize,
    WorkGroupId,
    LocalInvocationId,
    GlobalInvocationId,
    LocalInvocationIndex,
    DepthRange,
    PrimitiveId,
    InvocationId,
    Layer,
    PatchVerticesIn,
    TessLevelOuter,
    TessLevelInner,
    TessCoord,
    BoundingBox,
    /// `gl_in` and `gl_out`: one block with position and size for each corner.
    PerVertexIn,
    PerVertexOut,
}

/// The number for the types that the language makes itself.
const OWN: u32 = u32::MAX;

fn block(name: &str, members: &[(&str, Type)]) -> Type {
    let members = members.iter().map(|(name, ty)| Member {
        name: (*name).into(),
        ty: ty.clone(),
        row_major: false,
        offset: None,
        location: None,
        precision: Precision::None,
    });
    Type::Struct(Arc::new(Struct { name: name.into(), members: members.collect(), id: OWN }))
}

fn per_vertex() -> Type {
    block("gl_PerVertex", &[("gl_Position", Type::vector(Scalar::Float, 4)), ("gl_PointSize", Type::FLOAT)])
}

/// The variable of this name in a stage.
pub fn variable(name: &str, scope: &Scope<'_>) -> Option<(Type, Storage, Variable)> {
    use Storage::{In, Out, Uniform};
    use Variable as V;
    let float = |rows| Type::vector(Scalar::Float, rows);
    let uvec3 = Type::vector(Scalar::Uint, 3);
    let (v300, v310, v320) = (scope.version >= 300, scope.version >= 310, scope.version >= 320);
    let samples = v320 || scope.has("GL_OES_sample_variables");
    let corners = |count: u32| Type::Array(Arc::new(per_vertex()), Some(count));
    if name == "gl_DepthRange" {
        let members = [("near", Type::FLOAT), ("far", Type::FLOAT), ("diff", Type::FLOAT)];
        return Some((block("gl_DepthRangeParameters", &members), Uniform, V::DepthRange));
    }
    Some(match scope.stage {
        Stage::Vertex => match name {
            "gl_Position" => (float(4), Out, V::Position),
            "gl_PointSize" => (float(1), Out, V::PointSize),
            "gl_VertexID" if v300 => (Type::INT, In, V::VertexId),
            "gl_InstanceID" if v300 => (Type::INT, In, V::InstanceId),
            _ => return None,
        },
        Stage::Fragment => match name {
            "gl_FragCoord" => (float(4), In, V::FragCoord),
            "gl_FrontFacing" => (Type::BOOL, In, V::FrontFacing),
            "gl_PointCoord" => (float(2), In, V::PointCoord),
            "gl_FragColor" if !v300 => (float(4), Out, V::FragColor),
            "gl_FragData" if !v300 => {
                let count = if scope.has("GL_EXT_draw_buffers") { limits::DRAW_BUFFERS as u32 } else { 1 };
                (Type::array(float(4), count), Out, V::FragData)
            }
            "gl_FragDepth" if v300 => (Type::FLOAT, Out, V::FragDepth),
            "gl_FragDepthEXT" if scope.has("GL_EXT_frag_depth") => (Type::FLOAT, Out, V::FragDepth),
            "gl_HelperInvocation" if v310 => (Type::BOOL, In, V::HelperInvocation),
            "gl_SampleID" if samples => (Type::INT, In, V::SampleId),
            "gl_SamplePosition" if samples => (float(2), In, V::SamplePosition),
            "gl_SampleMaskIn" if samples => (Type::array(Type::INT, 1), In, V::SampleMaskIn),
            "gl_SampleMask" if samples => (Type::array(Type::INT, 1), Out, V::SampleMask),
            "gl_NumSamples" if samples => (Type::INT, Uniform, V::NumSamples),
            "gl_PrimitiveID" if v320 => (Type::INT, In, V::PrimitiveId),
            "gl_Layer" if v320 => (Type::INT, In, V::Layer),
            _ => return None,
        },
        Stage::Compute => match name {
            "gl_NumWorkGroups" => (uvec3, In, V::NumWorkGroups),
            "gl_WorkGroupSize" => (uvec3, Storage::Const, V::WorkGroupSize),
            "gl_WorkGroupID" => (uvec3, In, V::WorkGroupId),
            "gl_LocalInvocationID" => (uvec3, In, V::LocalInvocationId),
            "gl_GlobalInvocationID" => (uvec3, In, V::GlobalInvocationId),
            "gl_LocalInvocationIndex" => (Type::UINT, In, V::LocalInvocationIndex),
            _ => return None,
        },
        Stage::Geometry => match name {
            // The kind of the input decides how many there are.
            "gl_in" => (Type::Array(Arc::new(per_vertex()), None), In, V::PerVertexIn),
            "gl_Position" => (float(4), Out, V::Position),
            "gl_PointSize" => (float(1), Out, V::PointSize),
            "gl_PrimitiveIDIn" => (Type::INT, In, V::PrimitiveId),
            "gl_InvocationID" => (Type::INT, In, V::InvocationId),
            "gl_PrimitiveID" => (Type::INT, Out, V::PrimitiveId),
            "gl_Layer" => (Type::INT, Out, V::Layer),
            _ => return None,
        },
        Stage::TessControl => match name {
            "gl_in" => (corners(limits::PATCH_VERTICES as u32), In, V::PerVertexIn),
            "gl_out" => (Type::Array(Arc::new(per_vertex()), None), Out, V::PerVertexOut),
            "gl_PatchVerticesIn" => (Type::INT, In, V::PatchVerticesIn),
            "gl_PrimitiveID" => (Type::INT, In, V::PrimitiveId),
            "gl_InvocationID" => (Type::INT, In, V::InvocationId),
            "gl_TessLevelOuter" => (Type::array(Type::FLOAT, 4), Out, V::TessLevelOuter),
            "gl_TessLevelInner" => (Type::array(Type::FLOAT, 2), Out, V::TessLevelInner),
            "gl_BoundingBox" | "gl_BoundingBoxEXT" | "gl_BoundingBoxOES" => {
                (Type::array(float(4), 2), Out, V::BoundingBox)
            }
            _ => return None,
        },
        Stage::TessEvaluation => match name {
            "gl_in" => (corners(limits::PATCH_VERTICES as u32), In, V::PerVertexIn),
            "gl_Position" => (float(4), Out, V::Position),
            "gl_PointSize" => (float(1), Out, V::PointSize),
            "gl_PatchVerticesIn" => (Type::INT, In, V::PatchVerticesIn),
            "gl_PrimitiveID" => (Type::INT, In, V::PrimitiveId),
            "gl_TessCoord" => (float(3), In, V::TessCoord),
            "gl_TessLevelOuter" => (Type::array(Type::FLOAT, 4), In, V::TessLevelOuter),
            "gl_TessLevelInner" => (Type::array(Type::FLOAT, 2), In, V::TessLevelInner),
            _ => return None,
        },
    })
}

/// A constant such as `gl_MaxVertexAttribs`: its type and its numbers.
pub fn constant(name: &str, scope: &Scope<'_>) -> Option<(Type, Vec<u32>)> {
    let since = |version, value: usize| (scope.version >= version).then_some(value);
    let value = match name {
        "gl_MaxVertexAttribs" => since(100, limits::VERTEX_ATTRIBS),
        "gl_MaxVertexUniformVectors" => since(100, limits::VERTEX_UNIFORM_VECTORS),
        "gl_MaxFragmentUniformVectors" => since(100, limits::FRAGMENT_UNIFORM_VECTORS),
        "gl_MaxVaryingVectors" if scope.version < 300 => Some(limits::VARYING_VECTORS),
        "gl_MaxVertexOutputVectors" => since(300, limits::VARYING_VECTORS + 1),
        "gl_MaxFragmentInputVectors" => since(300, limits::VARYING_VECTORS),
        "gl_MaxVertexTextureImageUnits" | "gl_MaxTextureImageUnits" => since(100, limits::TEXTURE_UNITS),
        "gl_MaxCombinedTextureImageUnits" => since(100, limits::COMBINED_TEXTURE_UNITS),
        "gl_MaxDrawBuffers" if scope.version < 300 && !scope.has("GL_EXT_draw_buffers") => Some(1),
        "gl_MaxDrawBuffers" => Some(limits::DRAW_BUFFERS),
        "gl_MinProgramTexelOffset" => {
            return since(300, 0).map(|_| (Type::INT, vec![limits::TEXEL_OFFSET.0 as u32]));
        }
        "gl_MaxProgramTexelOffset" => since(300, limits::TEXEL_OFFSET.1 as usize),
        "gl_MaxImageUnits" => since(310, limits::IMAGE_UNITS),
        "gl_MaxVertexImageUniforms" | "gl_MaxGeometryImageUniforms" => since(310, 0),
        "gl_MaxTessControlImageUniforms" | "gl_MaxTessEvaluationImageUniforms" => since(310, 0),
        "gl_MaxFragmentImageUniforms" | "gl_MaxComputeImageUniforms" => since(310, limits::IMAGE_UNIFORMS),
        "gl_MaxCombinedImageUniforms" => since(310, limits::IMAGE_UNIFORMS),
        "gl_MaxCombinedShaderOutputResources" => {
            since(310, limits::IMAGE_UNIFORMS + limits::DRAW_BUFFERS + limits::STORAGE_BLOCKS)
        }
        "gl_MaxComputeUniformComponents" => since(310, limits::FRAGMENT_UNIFORM_VECTORS * 4),
        "gl_MaxComputeTextureImageUnits" => since(310, limits::TEXTURE_UNITS),
        "gl_MaxComputeAtomicCounters" | "gl_MaxFragmentAtomicCounters" => since(310, limits::ATOMIC_COUNTERS),
        "gl_MaxCombinedAtomicCounters" => since(310, limits::ATOMIC_COUNTERS),
        "gl_MaxComputeAtomicCounterBuffers" | "gl_MaxFragmentAtomicCounterBuffers" => {
            since(310, limits::ATOMIC_BUFFERS)
        }
        "gl_MaxCombinedAtomicCounterBuffers" => since(310, limits::ATOMIC_BUFFERS),
        "gl_MaxVertexAtomicCounters" | "gl_MaxVertexAtomicCounterBuffers" => since(310, 0),
        "gl_MaxGeometryAtomicCounters" | "gl_MaxGeometryAtomicCounterBuffers" => since(310, 0),
        "gl_MaxTessControlAtomicCounters" | "gl_MaxTessControlAtomicCounterBuffers" => since(310, 0),
        "gl_MaxTessEvaluationAtomicCounters" | "gl_MaxTessEvaluationAtomicCounterBuffers" => since(310, 0),
        "gl_MaxAtomicCounterBindings" => since(310, limits::ATOMIC_BUFFER_BINDINGS),
        "gl_MaxAtomicCounterBufferSize" => since(310, limits::ATOMIC_BUFFER_SIZE),
        "gl_MaxGeometryInputComponents" | "gl_MaxGeometryOutputComponents" => {
            since(310, limits::GEOMETRY_COMPONENTS)
        }
        "gl_MaxGeometryTextureImageUnits" => since(310, limits::TEXTURE_UNITS),
        "gl_MaxGeometryOutputVertices" => since(310, limits::GEOMETRY_VERTICES),
        "gl_MaxGeometryTotalOutputComponents" => since(310, limits::GEOMETRY_TOTAL_COMPONENTS),
        "gl_MaxGeometryUniformComponents" => since(310, limits::VERTEX_UNIFORM_VECTORS * 4),
        "gl_MaxPatchVertices" => since(310, limits::PATCH_VERTICES),
        "gl_MaxTessGenLevel" => since(310, limits::TESS_LEVEL),
        "gl_MaxTessControlInputComponents" | "gl_MaxTessControlOutputComponents" => {
            since(310, limits::GEOMETRY_COMPONENTS)
        }
        "gl_MaxTessEvaluationInputComponents" | "gl_MaxTessEvaluationOutputComponents" => {
            since(310, limits::GEOMETRY_COMPONENTS)
        }
        "gl_MaxTessControlTextureImageUnits" | "gl_MaxTessEvaluationTextureImageUnits" => {
            since(310, limits::TEXTURE_UNITS)
        }
        "gl_MaxTessControlUniformComponents" | "gl_MaxTessEvaluationUniformComponents" => {
            since(310, limits::VERTEX_UNIFORM_VECTORS * 4)
        }
        "gl_MaxTessControlTotalOutputComponents" => since(310, 4096),
        "gl_MaxTessPatchComponents" => since(310, 120),
        "gl_MaxSamples" => since(320, limits::SAMPLES),
        "gl_MaxComputeWorkGroupCount" => {
            return since(310, 0).map(|_| (uvec_int3(), vec![limits::COMPUTE_GROUPS as u32; 3]));
        }
        "gl_MaxComputeWorkGroupSize" => {
            return since(310, 0)
                .map(|_| (uvec_int3(), limits::COMPUTE_GROUP_SIZE.map(|v| v as u32).to_vec()));
        }
        _ => None,
    };
    value.map(|v| (Type::INT, vec![v as u32]))
}

fn uvec_int3() -> Type {
    Type::vector(Scalar::Int, 3)
}
