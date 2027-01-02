//! `texture2D`, `textureProjLodOffset` and all functions between them.

use super::{Found, Function, Scope};
use crate::glsl::Stage;
use crate::glsl::types::{Dim, Sampler, Scalar, Type};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TextureOp {
    /// The size of the pixels decides which level is read.
    Sample,
    /// An argument has the level.
    Lod,
    /// Two arguments have the differences to the pixels beside.
    Grad,
    /// One texel, by its number.
    Fetch,
    /// One component of the four texels around a place.
    Gather,
    Size,
}

/// A call of a texture function. The numbers are places in the list of arguments.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TextureCall {
    pub op: TextureOp,
    /// The last number of the coordinates divides the others.
    pub proj: bool,
    pub lod: Option<u8>,
    /// The second one follows it.
    pub grad: Option<u8>,
    pub offset: Option<u8>,
    /// The offset is an array with one for each of four texels.
    pub offsets: bool,
    pub bias: Option<u8>,
    /// What a depth is compared with, if it is not a part of the coordinates.
    pub compare: Option<u8>,
    pub component: Option<u8>,
}

/// What a name says.
#[derive(Clone, Copy)]
struct Named {
    op: TextureOp,
    proj: bool,
    offset: bool,
    offsets: bool,
    /// Names of version 1.00 have the kind of the texture.
    dim: Option<(Dim, bool)>,
}

fn read_name(name: &str, scope: &Scope<'_>) -> Option<Named> {
    let plain = Named { op: TextureOp::Sample, proj: false, offset: false, offsets: false, dim: None };
    if name == crate::glsl::rewrite::FETCH {
        return Some(Named { op: TextureOp::Fetch, ..plain });
    }
    if scope.version >= 300 {
        if name == "texelFetch" || name == "texelFetchOffset" {
            return Some(Named { op: TextureOp::Fetch, offset: name.ends_with("Offset"), ..plain });
        }
        let rest = name.strip_prefix("texture")?;
        if rest == "Size" {
            return Some(Named { op: TextureOp::Size, ..plain });
        }
        if let Some(rest) = rest.strip_prefix("Gather") {
            let offsets = scope.version >= 320 || scope.has_either("gpu_shader5");
            let known =
                scope.version >= 310 && (matches!(rest, "" | "Offset") || (rest == "Offsets" && offsets));
            let (offset, offsets) = (!rest.is_empty(), rest == "Offsets");
            return known.then_some(Named { op: TextureOp::Gather, offset, offsets, ..plain });
        }
        let (rest, proj) = rest.strip_prefix("Proj").map_or((rest, false), |r| (r, true));
        let (rest, op) = if let Some(r) = rest.strip_prefix("Lod") {
            (r, TextureOp::Lod)
        } else if let Some(r) = rest.strip_prefix("Grad") {
            (r, TextureOp::Grad)
        } else {
            (rest, TextureOp::Sample)
        };
        return matches!(rest, "" | "Offset").then(|| Named { op, proj, offset: !rest.is_empty(), ..plain });
    }
    let (rest, shadow) = match name.strip_prefix("shadow") {
        Some(rest) if scope.has("GL_EXT_shadow_samplers") => (rest, true),
        _ => (name.strip_prefix("texture")?, false),
    };
    let (rest, dim) = if let Some(r) = rest.strip_prefix("2D") {
        (r, Dim::D2)
    } else if let Some(r) = rest.strip_prefix("Cube") {
        (r, Dim::Cube)
    } else {
        (rest.strip_prefix("3D").filter(|_| scope.has("GL_OES_texture_3D"))?, Dim::D3)
    };
    let (rest, proj) = rest.strip_prefix("Proj").map_or((rest, false), |r| (r, true));
    let lod = scope.has("GL_EXT_shader_texture_lod") && scope.stage == Stage::Fragment;
    let op = match rest {
        "" if !shadow => TextureOp::Sample,
        "EXT" if shadow && dim == Dim::D2 => TextureOp::Sample,
        "Lod" if scope.stage != Stage::Fragment && !shadow => TextureOp::Lod,
        "LodEXT" if lod && !shadow => TextureOp::Lod,
        "GradEXT" if lod && !shadow => TextureOp::Grad,
        _ => return None,
    };
    (!(proj && dim == Dim::Cube)).then_some(Named { op, proj, dim: Some((dim, shadow)), ..plain })
}

pub(super) fn is_function(name: &str, scope: &Scope<'_>) -> bool {
    read_name(name, scope).is_some()
}

impl Sampler {
    /// How many numbers the size and an offset have.
    pub fn dimensions(self) -> u8 {
        match self.dim {
            Dim::D2 => 2,
            Dim::D3 | Dim::Cube => 3,
            Dim::Buffer => 1,
        }
    }
}

pub fn resolve(name: &str, args: &[Type], scope: &Scope<'_>) -> Option<Found> {
    let named = read_name(name, scope)?;
    let Some(Type::Sampler(s)) = args.first() else { return None };
    let is_float = |i: usize, rows: u8| args.get(i) == Some(&Type::vector(Scalar::Float, rows));
    let is_int = |i: usize, rows: u8| args.get(i) == Some(&Type::vector(Scalar::Int, rows));
    if let Some((dim, shadow)) = named.dim
        && (s.dim != dim || s.shadow != shadow)
    {
        return None;
    }
    let mut call = TextureCall {
        op: named.op,
        proj: named.proj,
        lod: None,
        grad: None,
        offset: None,
        offsets: named.offsets,
        bias: None,
        compare: None,
        component: None,
    };
    let texel = Type::vector(s.scalar, 4);
    let done = |call, result, count: usize| {
        (args.len() == count).then_some(Found { function: Function::Texture(call), result, writes: 0 })
    };
    // Without the extension, shadows of cubes and arrays choose their level alone.
    let is_plain_shadow = s.shadow && !scope.has("GL_EXT_texture_shadow_lod");
    let has_levels = !s.multisample && s.dim != Dim::Buffer;
    let size = s.dimensions();
    match named.op {
        TextureOp::Size => {
            let rows = if s.dim == Dim::Cube { 2 } else { size } + u8::from(s.array);
            if has_levels {
                call.lod = is_int(1, 1).then_some(1);
                call.lod?;
            }
            return done(call, Type::vector(Scalar::Int, rows), 1 + usize::from(has_levels));
        }
        TextureOp::Fetch => {
            if s.dim == Dim::Cube || s.shadow || !is_int(1, size + u8::from(s.array)) {
                return None;
            }
            // The number of a sample stands in the place of the level.
            let mut count = 2;
            if s.dim != Dim::Buffer {
                call.lod = is_int(2, 1).then_some(2);
                call.lod?;
                count = 3;
            }
            if named.offset {
                if !has_levels || !is_int(3, size) {
                    return None;
                }
                (call.offset, count) = (Some(3), 4);
            }
            return done(call, texel, count);
        }
        _ => {}
    }
    if !has_levels {
        return None;
    }
    let plain = size + u8::from(s.array);
    // The place, with the depth to compare behind it where there is room.
    let gather = named.op == TextureOp::Gather;
    let outside = s.shadow && (gather || plain == 4);
    let place = plain + u8::from(s.shadow && !outside);
    let place_fits = if named.proj {
        !s.array && s.dim != Dim::Cube && (is_float(1, 4) || (is_float(1, plain + 1) && !s.shadow))
    } else {
        is_float(1, place)
    };
    if !place_fits {
        return None;
    }
    let mut next = 2;
    if outside {
        if !is_float(next, 1) {
            return None;
        }
        call.compare = Some(next as u8);
        next += 1;
    }
    match named.op {
        TextureOp::Lod => {
            if !is_float(next, 1) || (is_plain_shadow && (s.array || s.dim == Dim::Cube)) {
                return None;
            }
            call.lod = Some(next as u8);
            next += 1;
        }
        TextureOp::Grad => {
            if !is_float(next, size) || !is_float(next + 1, size) || outside {
                return None;
            }
            call.grad = Some(next as u8);
            next += 2;
        }
        _ => {}
    }
    if named.offset {
        let fits = if named.offsets {
            args.get(next) == Some(&Type::array(Type::vector(Scalar::Int, 2), 4))
        } else {
            is_int(next, size)
        };
        if !fits
            || s.dim == Dim::Cube
            || (is_plain_shadow && s.array && !gather && named.op == TextureOp::Sample)
        {
            return None;
        }
        call.offset = Some(next as u8);
        next += 1;
    }
    if gather {
        if s.dim == Dim::D3 {
            return None;
        }
        if !s.shadow && next < args.len() {
            call.component = is_int(next, 1).then_some(next as u8);
            call.component?;
            next += 1;
        }
    }
    if named.op == TextureOp::Sample && next < args.len() {
        let allowed = scope.stage == Stage::Fragment && !(is_plain_shadow && (outside || s.array));
        if !allowed || !is_float(next, 1) {
            return None;
        }
        call.bias = Some(next as u8);
        next += 1;
    }
    let result = if s.shadow && !gather { Type::FLOAT } else { texel };
    done(call, result, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(call: &str, version: u32, extensions: &[&'static str]) -> Option<(TextureCall, String)> {
        let (name, args) = call.split_once('(').unwrap();
        let word = |w: &str| match w {
            "ivec2x4" => Type::array(Type::vector(Scalar::Int, 2), 4),
            w => Type::from_word(w, 320).unwrap(),
        };
        let args: Vec<_> = args.trim_end_matches(')').split(',').map(|w| word(w.trim())).collect();
        let found = resolve(name, &args, &Scope { stage: Stage::Fragment, version, extensions })?;
        let Function::Texture(call) = found.function else { panic!("not a texture function") };
        Some((call, found.result.to_string()))
    }

    #[test]
    fn calls_have_the_right_arguments() {
        let good = [
            ("texture2D(sampler2D, vec2)", 100, "vec4"),
            ("texture2D(sampler2D, vec2, float)", 100, "vec4"),
            ("texture2DProj(sampler2D, vec3)", 100, "vec4"),
            ("texture2DProj(sampler2D, vec4)", 100, "vec4"),
            ("textureCube(samplerCube, vec3)", 100, "vec4"),
            ("texture2D(samplerExternalOES, vec2)", 100, "vec4"),
            ("texture(isampler3D, vec3)", 300, "ivec4"),
            ("texture(sampler2DShadow, vec3)", 300, "float"),
            ("texture(samplerCubeShadow, vec4)", 300, "float"),
            ("texture(sampler2DArrayShadow, vec4)", 300, "float"),
            ("texture(samplerCubeArrayShadow, vec4, float)", 320, "float"),
            ("textureProjLodOffset(usampler2D, vec4, float, ivec2)", 300, "uvec4"),
            ("textureGradOffset(sampler2DArray, vec3, vec2, vec2, ivec2)", 300, "vec4"),
            ("texelFetch(sampler2DMS, ivec2, int)", 310, "vec4"),
            ("texelFetch(samplerBuffer, int)", 320, "vec4"),
            ("textureSize(sampler2DArray, int)", 300, "ivec3"),
            ("textureSize(samplerCube, int)", 300, "ivec2"),
            ("textureSize(sampler2DMS)", 310, "ivec2"),
            ("textureGather(sampler2D, vec2, int)", 310, "vec4"),
            ("textureGather(sampler2DShadow, vec2, float)", 310, "vec4"),
            ("textureGatherOffsets(sampler2D, vec2, ivec2x4)", 320, "vec4"),
        ];
        for (call, version, result) in good {
            assert_eq!(find(call, version, &[]).map(|f| f.1).as_deref(), Some(result), "{call}");
        }
        let bad = [
            ("texture2D(sampler2D, vec3)", 100),
            ("texture2DLod(sampler2D, vec2, float)", 100),
            ("texture2D(samplerCube, vec3)", 100),
            ("texture2D(sampler2D, vec2)", 300),
            ("texture(sampler2D, vec2)", 100),
            ("textureLod(samplerCubeShadow, vec4, float)", 300),
            ("textureOffset(samplerCube, vec3, ivec3)", 300),
            ("textureProj(sampler2DArray, vec4)", 300),
            ("textureGather(sampler3D, vec3)", 310),
            ("texelFetch(samplerCube, ivec3, int)", 300),
        ];
        for (call, version) in bad {
            assert!(find(call, version, &[]).is_none(), "{call}");
        }
        assert!(
            find("texture2DLodEXT(sampler2D, vec2, float)", 100, &["GL_EXT_shader_texture_lod"]).is_some()
        );
        let more = [
            "texture(sampler2DArrayShadow, vec4, float)",
            "texture(samplerCubeArrayShadow, vec4, float, float)",
            "textureOffset(sampler2DArrayShadow, vec4, ivec2, float)",
            "textureLod(sampler2DArrayShadow, vec4, float)",
            "textureLod(samplerCubeShadow, vec4, float)",
            "textureLod(samplerCubeArrayShadow, vec4, float, float)",
            "textureLodOffset(sampler2DArrayShadow, vec4, float, ivec2)",
        ];
        for call in more {
            assert!(find(call, 320, &[]).is_none(), "{call}");
            assert_eq!(find(call, 320, &["GL_EXT_texture_shadow_lod"]).unwrap().1, "float", "{call}");
        }
        let (call, _) = find("textureProjOffset(sampler2D, vec3, ivec2, float)", 300, &[]).unwrap();
        assert_eq!((call.proj, call.offset, call.bias), (true, Some(2), Some(3)));
    }
}
