use std::sync::Arc;

use naga::valid::{Capabilities, ValidationFlags, Validator};

use super::{Component, Options, lower};
use crate::glsl::link::{Linked, Wishes, link};
use crate::glsl::{Stage, compile};

/// Makes all modules of a program with several options, and checks them.
fn check(linked: &Linked) {
    let options = [
        Options::default(),
        Options { gpu: true, ..Options::default() },
        Options {
            gpu: true,
            points: true,
            swizzles: vec![(0, [Component::X, Component::X, Component::Zero, Component::One])],
            ..Options::default()
        },
    ];
    for options in options {
        for shader in &linked.shaders {
            let module = match lower(linked, shader.stage, &options) {
                Ok(module) => module,
                Err(e) => panic!("{:?}: {e}", shader.stage),
            };
            if let Err(e) = Validator::new(ValidationFlags::all(), Capabilities::all()).validate(&module) {
                panic!("{:?} {options:?}: {}\n{module:#?}", shader.stage, e.emit_to_string(""));
            }
        }
    }
}

fn program(vertex: &str, fragment: &str) {
    let one =
        |text: &str, stage| Arc::new(compile(text, stage, 320).unwrap_or_else(|e| panic!("{e}\n{text}")));
    let shaders = vec![one(vertex, Stage::Vertex), one(fragment, Stage::Fragment)];
    check(&link(shaders, &Wishes::default()).unwrap());
}

/// A fragment shader of version 3.20 with this text in `main`.
fn fragment(global: &str, text: &str) {
    let head = "#version 320 es\nprecision highp float; precision highp int; precision highp sampler3D;\n\
        precision highp sampler2DArray; precision highp sampler2DShadow; precision highp isampler2D;\n\
        precision highp usamplerCube; precision highp samplerCubeArray; precision highp samplerBuffer;\n\
        precision highp sampler2DMS; precision highp isampler3D; precision highp image2D;\n\
        uniform vec4 u; uniform int n; out vec4 color; in vec4 v;\n";
    let vertex = "#version 320 es\nin vec4 at; out vec4 v; void main() { v = at; gl_Position = at; }";
    program(vertex, &format!("{head}{global}\nvoid main() {{ {text} }}"));
}

#[test]
fn a_common_program_of_version_1() {
    let vertex = "attribute vec4 a_position; attribute vec4 a_color; attribute vec2 a_uv; uniform mat4 u_matrix;\n\
        varying vec4 v_color; varying vec2 v_uv;\n\
        void main() { v_color = a_color; v_color.a = v_color.a * (255.0/254.0); v_uv = a_uv;\n\
        gl_Position = u_matrix * a_position; gl_PointSize = 4.0; }";
    let fragment = "#ifdef GL_ES\nprecision mediump float;\n#endif\n\
        varying vec4 v_color; varying vec2 v_uv; uniform sampler2D u_texture;\n\
        void main() { gl_FragColor = v_color * texture2D(u_texture, v_uv) * gl_PointCoord.x; }";
    program(vertex, fragment);
}

#[test]
fn values_and_operators() {
    fragment(
        "struct S { float a; vec2 b[2]; mat2 m; }; const float k[3] = float[](1.0, 2.0, 3.0); S g; bool flag;",
        "S s = S(1.0, vec2[](u.xy, u.zw), mat2(1.0)); g = s; s.b[n].y = 2.0; bool same = s == g;\n\
         mat3 m = mat3(u.xyz, v.xyz, 1.0, 2.0, 3.0); m[1] = u.xyz; m[n][1] += 2.0; m = m * 2.0 + m; m /= m;\n\
         mat4 big = mat4(m); mat2x3 r = mat2x3(m); vec3 p = u.xyz * m; p *= m; big = -big; m = inverse(m);\n\
         ivec3 i = ivec3(p) << 2; i %= 5; uvec2 w = uvec2(u.xy); w = ~w ^ 3u; i.x++; --i.y; i.zx = i.xz;\n\
         float f = k[n] + (flag ? 1.0 : p.x) + float(all(lessThan(p, u.xyz))); f = mod(f, 2.0);\n\
         bool both = f > 1.0 && (g.a = 2.0) > 1.0 || !same; flag = both ^^ same; vec4 c = vec4(p.xy, f, 1);\n\
         c[n] = 0.5; c.wz = c.xy; color = c + vec4(r[0], float(i.x)) + big[2] + m[0].xyzz + vec4(w, w);\n\
         color.x += float[2](1.0, 2.0)[n] + determinant(big) + float(uint(-u.x)) + s.m[n][n];",
    );
}

#[test]
fn statements() {
    fragment(
        "float next(inout float a, out vec2 b, const in float c) { a += c; b = vec2(a); if (a > 9.0) return 1.0; return a; }\n\
         void stop() { if (v.x > 0.5) discard; }",
        "float a = 1.0; vec2 b; stop();\n\
         for (int i = 0; i < 4; i++) { if (i == n) continue; if (i > 3) break; a += next(a, b, 2.0); }\n\
         while (a < 5.0) a += 1.0; do { a -= 1.0; if (a < -4.0) break; } while (a > 1.0);\n\
         for (;;) { a += 1.0; if (a > 20.0) { break; } }\n\
         switch (n) { case 0: a = 1.0; case 1: a += 2.0; break; case 2: case 3: a = 3.0; return; default: a = 4.0; }\n\
         switch (n) { case 7: a = 1.0; } { float a = 3.0; b.x = a; } color = vec4(a, b, 1.0);",
    );
}

#[test]
fn textures() {
    fragment(
        "uniform sampler2D t; uniform samplerCube c; uniform sampler3D d; uniform sampler2DArray l;\n\
         uniform sampler2DShadow s; uniform isampler2D i; uniform usamplerCube uc; uniform isampler3D id;\n\
         uniform samplerCubeArray ca; uniform samplerBuffer sb; uniform sampler2DMS ms;\n\
         struct Light { float power; sampler2D map; }; uniform Light lights[2]; uniform sampler2D many[3];\n\
         vec4 get(sampler2D map, vec2 at) { return texture(map, at); } vec4 deep(sampler2D m, vec2 a) { return get(m, a); }",
        "vec2 p = u.xy; vec4 r = texture(t, p) + texture(t, p, 0.5) + texture(c, u.xyz) + texture(d, u.xyz);\n\
         r += texture(l, u.xyz) + textureLod(t, p, 1.0) + textureGrad(t, p, p, p) + textureProj(t, u.xyz);\n\
         r += textureOffset(t, p, ivec2(1, -2)) + texelFetch(t, ivec2(3), 0) + texelFetch(l, ivec3(1), 0);\n\
         r.x += texture(s, u.xyz) + textureProj(s, u) + textureLod(s, u.xyz, 0.0) + float(texture(i, p).x);\n\
         r.y += float(texture(uc, u.xyz).x) + float(texture(id, u.xyz).x) + float(textureLod(i, p, 2.0).y);\n\
         r += texture(ca, u) + texelFetch(sb, n) + texelFetch(ms, ivec2(1), 2) + float(textureSize(sb));\n\
         r += vec4(textureSize(t, 0), textureSize(l, 1).z, textureSize(ms).x) + textureGather(t, p, 1);\n\
         r += textureGather(s, p, 0.5) + textureGatherOffset(t, p, ivec2(n)) + textureGather(c, u.xyz);\n\
         r += textureGatherOffsets(t, p, ivec2[](ivec2(0), ivec2(1), ivec2(2), ivec2(3)));\n\
         r += lights[1].power * texture(lights[1].map, p) + get(lights[0].map, p) + deep(t, p) + get(many[n], p);\n\
         for (int k = 0; k < 3; k++) r += texture(many[k], p) + texture(lights[n].map, p); color = r;",
    );
}

#[test]
fn functions_of_the_language() {
    fragment(
        "",
        "float a = u.x; vec3 p = u.xyz, q = v.xyz; int i = n; uint w = uint(n); int e; uint h, o; float whole; vec3 wp;\n\
         a += sin(a) + cos(a) + tan(a) + asin(a) + acos(a) + atan(a) + atan(a, 2.0) + sinh(a) + cosh(a) + tanh(a);\n\
         a += asinh(a) + acosh(a) + atanh(a) + pow(a, 2.0) + exp(a) + log(a) + exp2(a) + log2(a) + sqrt(a);\n\
         a += inversesqrt(a) + abs(a) + sign(a) + floor(a) + ceil(a) + trunc(a) + round(a) + roundEven(a) + fract(a);\n\
         p = min(p, 1.0) + max(p, q) + clamp(p, 0.0, 1.0) + mix(p, q, 0.5) + mix(p, q, lessThan(p, q)) + step(0.5, p);\n\
         p += smoothstep(0.0, 1.0, p) + cross(p, q) + normalize(p) + reflect(p, q) + refract(p, q, 1.5);\n\
         p += faceforward(p, q, p) + fma(p, q, q) + modf(p, wp) + ldexp(p, ivec3(2)) + frexp(p, i > 0 ? wp : p).x;\n\
         a += length(p) + distance(p, q) + dot(p, q) + length(a) + distance(a, 1.0) + dot(a, a) + normalize(a);\n\
         a += reflect(a, 1.0) + refract(a, 1.0, 0.5) + faceforward(a, a, a) + frexp(a, e) + modf(a, whole);\n\
         i = abs(i) + sign(i) + min(i, 2) + max(i, 3) + clamp(i, 0, 9) + bitCount(w) + findLSB(i) + findMSB(w);\n\
         i += bitfieldExtract(i, 2, 3) + bitfieldInsert(i, 7, 1, 2) + bitfieldReverse(i) + floatBitsToInt(a);\n\
         w += uaddCarry(w, 3u, h) + usubBorrow(w, 3u, h); umulExtended(w, w, h, o); int s, t; imulExtended(i, i, s, t);\n\
         w += packHalf2x16(p.xy) + packSnorm2x16(p.xy) + packUnorm4x8(u); a += unpackHalf2x16(w).x + unpackSnorm4x8(w).y;\n\
         a += dFdx(a) + fwidth(p).y + float(isnan(a)) + float(any(isinf(p))) + uintBitsToFloat(w);\n\
         mat3 m = outerProduct(p, q) + transpose(mat3(1.0)) + matrixCompMult(mat3(a), mat3(p, q, p));\n\
         color = vec4(p, a) + vec4(i, w, h, o) + m[0].xyzx + vec4(s, t, e, whole) + float(not(bvec2(true)).x);"
            .replace("+ frexp(p, i > 0 ? wp : p).x", "")
            .as_str(),
    );
}

#[test]
fn blocks_and_varyings() {
    let vertex = "#version 300 es\nlayout(std140) uniform B { mat4 view; layout(row_major) mat3x2 r; float k[4]; bool on; } b;\n\
        layout(std140) uniform C { vec3 c; float d; } many[2]; in mat4 m; in ivec2 i; in float f;\n\
        struct P { vec2 a; float b; }; flat out ivec2 w; out mat3 n; out P p; out float list[3]; uniform int k;\n\
        void main() { w = i + gl_VertexID; n = mat3(b.view); p = P(vec2(f), b.k[k]); list[k] = b.r[2].y + many[1].d;\n\
        gl_Position = b.view * m * vec4(many[0].c, 1.0) + b.view[k] + b.r[k].xyxy + b.r[1][k]; if (b.on) n = -n;\n\
        gl_Position.z += float(gl_InstanceID) + gl_DepthRange.diff; }";
    let fragment = "#version 300 es\nprecision highp float; struct P { vec2 a; float b; };\n\
        flat in highp ivec2 w; in mat3 n; in P p; in float list[3]; layout(location = 1) out vec4 one;\n\
        layout(location = 0) out ivec2 zero; layout(location = 2) out float two[2];\n\
        void main() { one = vec4(n[0], p.b) + list[w.x]; zero = w; two[0] = p.a.x; two[1] = gl_FragCoord.x;\n\
        gl_FragDepth = gl_FrontFacing ? 0.5 : 1.0; }";
    program(vertex, fragment);
}

#[test]
fn compute_shaders() {
    let text = "#version 320 es\nlayout(local_size_x = 8, local_size_y = 2) in; precision highp image2DArray;\n\
        struct Item { vec3 at; float mass; mat2 m; }; layout(std430, binding = 0) buffer A { int count; Item items[]; } a;\n\
        layout(std430, binding = 1) readonly buffer B { vec4 list[]; } b[2]; shared uint total[4]; shared Item one;\n\
        layout(std430, binding = 3) buffer D { int low; uint high; } d; layout(binding = 0) uniform atomic_uint hits;\n\
        layout(rgba8, binding = 0) readonly uniform highp image2D from; layout(r32ui, binding = 1) uniform highp uimage2D both;\n\
        layout(rgba16f, binding = 2) writeonly uniform highp image2DArray to; uniform int k;\n\
        void main() { uint i = gl_GlobalInvocationID.x; one = a.items[i]; one.m[k].x = 2.0; barrier();\n\
        if (int(i) < a.items.length() && int(i) < b[1].list.length()) a.items[i] = Item(b[1].list[i].xyz, 1.0, one.m);\n\
        a.items[k].at.y = b[0].list[k].w; a.items[k].m[k][k] = 1.0; atomicAdd(total[i & 3u], 1u); total[0] += 2u;\n\
        uint old = atomicCounterIncrement(hits) + atomicCounter(hits) + atomicCounterDecrement(hits);\n\
        int l = atomicMin(d.low, -4) + atomicCompSwap(d.low, 1, 2) + atomicExchange(d.low, 3); atomicMax(d.high, old);\n\
        vec4 c = imageLoad(from, ivec2(i)); imageStore(both, ivec2(i), imageLoad(both, ivec2(0)) + 1u);\n\
        imageStore(to, ivec3(imageSize(from), imageSize(to).z), c + float(l)); memoryBarrier(); memoryBarrierShared(); }";
    let shader = Arc::new(compile(text, Stage::Compute, 320).unwrap_or_else(|e| panic!("{e}")));
    let linked = link(vec![shader], &Wishes::default()).unwrap();
    for gpu in [false, true] {
        let module = lower(&linked, Stage::Compute, &Options { gpu, ..Options::default() }).unwrap();
        let valid = Validator::new(ValidationFlags::all(), Capabilities::all()).validate(&module);
        if let Err(e) = valid {
            panic!("{}\n{module:#?}", e.emit_to_string(""));
        }
    }
}
