use std::sync::Arc;

use super::code::{BUFFERS, Lanes, TRUE, input, output};
use super::frame::{Frame, Part};
use super::{Compile, Machine, PATIENCE, Shader};
use crate::glsl::link::{Wishes, link};
use crate::glsl::lower::{Options, lower};
use crate::glsl::{Stage, compile};

/// Numbers that look like chance and are the same each time.
fn numbers(count: usize) -> Vec<f32> {
    let mut state = 0x2545_f491u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state % 2000) as f32 / 100.0 - 10.0
    };
    (0..count).map(|_| next()).collect()
}

/// Runs four of a shader and gives the first color.
fn run(shader: &Shader, inputs: &[Lanes; input::COUNT], uniforms: &mut [f32]) -> ([Lanes; 4], Lanes) {
    let mut outputs = [[0; 4]; output::COUNT];
    let mut machine = Machine::default();
    let mut memory = vec![[0; 4]; shader.prepare(&mut machine)];
    let mut parts = [Part::EMPTY; BUFFERS];
    parts[0] = Part { at: uniforms.as_mut_ptr().cast(), len: uniforms.len() as u64 * 4 };
    let calls = shader.code.calls.as_ptr();
    let frame = Frame::new(inputs.as_ptr(), outputs.as_mut_ptr(), memory.as_mut_ptr(), parts.as_ptr(), calls);
    // SAFETY: all addresses are those of memory with the right size, which lives through the call.
    assert_eq!(unsafe { shader.run(&mut machine, &frame, 0) }, 0);
    ([0, 1, 2, 3].map(|i| outputs[i]), outputs[output::GONE as usize])
}

/// Runs a fragment shader in both ways, which must agree, and gives its color for each of the four.
fn colors(global: &str, text: &str) -> ([Lanes; 4], Lanes) {
    let vertex = "#version 320 es\nin vec4 at; out vec4 v; flat out ivec4 w;\n\
        void main() { v = at; w = ivec4(at); gl_Position = at; }";
    let head = "#version 320 es\nprecision highp float; precision highp int;\n\
        uniform vec4 u[8]; uniform int n; in vec4 v; flat in ivec4 w; layout(location = 0) out vec4 color;\n";
    let fragment = format!("{head}{global}\nvoid main() {{ {text} }}");
    let one =
        |text: &str, stage| Arc::new(compile(text, stage, 320).unwrap_or_else(|e| panic!("{e}\n{text}")));
    let shaders = vec![one(vertex, Stage::Vertex), one(&fragment, Stage::Fragment)];
    let linked = link(shaders, &Wishes::default()).unwrap();
    let module = lower(&linked, Stage::Fragment, &Options::default()).unwrap();
    let mut inputs = [[0; 4]; input::COUNT];
    let given = numbers(input::COUNT * 4);
    for slot in &linked.varyings {
        for c in 0..slot.count {
            let at = usize::from(slot.location) * 4 + usize::from(slot.component + c);
            let float = slot.scalar == crate::glsl::types::Scalar::Float;
            inputs[at] = [0, 1, 2, 3].map(|i| {
                let v = given[at * 4 + i];
                if float { v.to_bits() } else { v as i32 as u32 }
            });
        }
    }
    inputs[input::LIVE as usize] = [TRUE; 4];
    let mut uniforms = numbers(64);
    let place = linked.uniforms.iter().find(|u| u.name == "n").map(|u| u.offset as usize / 4);
    if let Some(at) = place {
        uniforms[at] = f32::from_bits(3);
    }
    let (slow, fast) =
        (Shader::new(&module, Compile::Never).unwrap(), Shader::new(&module, Compile::WhenWorth).unwrap());
    let result = run(&slow, &inputs, &mut uniforms.clone());
    assert!(fast.compiled().is_none(), "nobody has used the shader");
    fast.expect(PATIENCE);
    if cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
        assert!(fast.compiled().is_some(), "the compiler refuses the shader");
    }
    let other = run(&fast, &inputs, &mut uniforms);
    assert_eq!(result, other, "compiled code gives another color for\n{fragment}\n{:#?}", slow.code.steps);
    result
}

/// The color of the first of the four, as floats.
fn color(global: &str, text: &str) -> [f32; 4] {
    colors(global, text).0.map(|lanes| f32::from_bits(lanes[0]))
}

#[test]
fn numbers_are_computed() {
    assert_eq!(color("", "color = vec4(1.0 + 2.0, 7 / 2, 7u % 4u, -(-3));"), [3.0, 3.0, 3.0, 3.0]);
    let bits =
        "int a = 0x12345678; color = vec4(a >> 28, bitfieldExtract(a, 4, 8), bitCount(a), findMSB(a));";
    assert_eq!(color("", bits), [1.0, f32::from(0x67u8), 13.0, 28.0]);
    let matrix = "mat2 m = mat2(1.0, 2.0, 3.0, 4.0); vec2 p = m * vec2(1.0, 10.0);\n\
        vec2 q = vec2(1.0, 10.0) * m; color = vec4(p, q);";
    assert_eq!(color("", matrix), [31.0, 42.0, 21.0, 43.0]);
    let inverse = "mat3 m = mat3(2.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 8.0); mat3 i = inverse(m);\n\
        color = vec4(i[0][0], i[1][1], i[2][2], determinant(m));";
    assert_eq!(color("", inverse), [0.5, 0.25, 0.125, 64.0]);
    let functions =
        "color = vec4(smoothstep(0.0, 2.0, 1.0), mix(1.0, 3.0, 0.5), step(1.0, 0.5), sign(-4.0));";
    assert_eq!(color("", functions), [0.5, 2.0, 0.0, -1.0]);
    let packed = "uint p = packUnorm4x8(vec4(0.0, 1.0, 0.0, 1.0)); vec4 q = unpackUnorm4x8(p);\n\
        color = vec4(p >> 24, q.y, unpackSnorm2x16(packSnorm2x16(vec2(-1.0, 1.0))));";
    assert_eq!(color("", packed), [255.0, 1.0, -1.0, 1.0]);
}

#[test]
fn branches_and_loops_end_for_each_alone() {
    let count = "int k = 0; for (int i = 0; i < 100; i++) { if (i == 3) continue; if (i > int(gl_FragCoord.x) + 5) break;\n\
        k += i; } color = vec4(k, 0, 0, 1);";
    let (own, _) = colors("", &count.replace("gl_FragCoord.x", "abs(v.x)"));
    let given = numbers(input::COUNT * 4);
    for i in 0..4 {
        let last = given[i].abs() as i32 + 5;
        let want: i32 = (0..100).take_while(|n| *n <= last).filter(|n| *n != 3).sum();
        assert_eq!(f32::from_bits(own[0][i]), want as f32, "number {i}");
    }
    let functions = "float f(float x) { if (x > 0.0) return 1.0; while (x < 0.0) { x += 1.0; if (x > -0.5) return 2.0; }\n\
        return 3.0; }";
    let (own, _) = colors(functions, "color = vec4(f(v.x), f(v.y), f(0.0), 1);");
    for i in 0..4 {
        let want = |v: f32| {
            if v > 0.0 {
                1.0
            } else if v < 0.0 {
                2.0
            } else {
                3.0
            }
        };
        assert_eq!(f32::from_bits(own[0][i]), want(given[i]));
    }
    let choices = "int k = 0; switch (w.x & 3) { case 0: k = 10; break; case 1: k = 20; case 2: k += 5; break;\n\
        default: k = 7; } color = vec4(k, w.x & 3, 0, 1);";
    let (own, _) = colors("", choices);
    for i in 0..4 {
        let want = [10.0, 25.0, 5.0, 7.0][f32::from_bits(own[1][i]) as usize];
        assert_eq!(f32::from_bits(own[0][i]), want);
    }
}

#[test]
fn pixels_can_be_thrown_away() {
    let (own, gone) = colors("", "if (v.x > 0.0) discard; color = vec4(1.0);");
    let given = numbers(input::COUNT * 4);
    for i in 0..4 {
        assert_eq!(gone[i] == TRUE, given[i] > 0.0, "number {i}");
        assert!(gone[i] == TRUE || own[0][i] == 1.0f32.to_bits());
    }
}

#[test]
fn elements_are_counted() {
    let text = "float a[5]; for (int i = 0; i < 5; i++) a[i] = float(i * i); int k = int(abs(v.x)) % 5;\n\
        vec4 q = vec4(1.0, 2.0, 3.0, 4.0); q[k % 4] = 9.0; color = vec4(a[k], q[k % 4], u[k % 8].x, a[n]);";
    let (own, _) = colors("", text);
    let (given, uniforms) = (numbers(input::COUNT * 4), numbers(64));
    for i in 0..4 {
        let k = given[i].abs() as usize % 5;
        let got = [0, 1, 2, 3].map(|c| f32::from_bits(own[c][i]));
        assert_eq!(got, [(k * k) as f32, 9.0, uniforms[k * 4], 9.0]);
    }
}

#[test]
fn both_ways_agree() {
    // The comparison is in the call.
    colors("", "color = sin(v) + cos(v) * tan(v) + exp2(v * 0.1) + log2(abs(v)) + pow(abs(v), vec4(1.7));");
    colors(
        "",
        "color = floor(v) + ceil(v) * fract(v) + round(v) + trunc(v) + sqrt(abs(v)) + inversesqrt(abs(v));",
    );
    colors("", "color = dFdx(v) + dFdy(v) + fwidth(v) + min(v, v.yxwz) + max(v, 0.5) + clamp(v, -1.0, 1.0);");
    colors(
        "",
        "color = vec4(w << 3) + vec4(w >> (w & 7)) + vec4(uvec4(w) / 3u) + vec4(w % 5) + vec4(w ^ 77);",
    );
    colors("", "color = vec4(lessThan(v, v.wzyx)) + vec4(isnan(v)) + vec4(not(equal(w, w.yxzw)));");
    colors(
        "",
        "color = normalize(v) + reflect(v, u[1]) + vec4(cross(v.xyz, u[0].xyz), dot(v, u[2])) + length(v);",
    );
    colors(
        "",
        "color = vec4(floatBitsToInt(v)) + vec4(uvec4(abs(v))) + vec4(ivec4(v)) + atan(v, v.yzwx) + asin(v / 10.0);",
    );
    let many =
        "vec4 f(vec4 a, inout vec4 b) { b += a; if (b.x > 3.0) return b * 2.0; a = b.wzyx; return a; }";
    colors(
        many,
        "vec4 s = v; for (int i = 0; i < 4; i++) { color += f(s, s); if (color.y > 20.0) break; } color += s;",
    );
    colors(
        "struct S { vec3 a; float b[3]; }; S g[2];",
        "g[n % 2].b[w.x & 1] = v.y; S s = g[1]; s.a = v.xyz; g[0] = s; color = vec4(g[w.y & 1].a, s.b[w.z & 1]);",
    );
}

#[test]
fn groups_wait_for_each_other() {
    let text = "#version 310 es\nlayout(local_size_x = 8) in; layout(std430, binding = 0) buffer B { uint sum[]; };\n\
        shared uint all[8]; void main() { all[gl_LocalInvocationID.x] = gl_LocalInvocationID.x + 1u;\n\
        uint own = gl_LocalInvocationID.x * 100u; memoryBarrierShared(); barrier(); uint s = own;\n\
        for (int i = 0; i < 8; i++) s += all[i]; sum[gl_LocalInvocationID.x] = s; atomicAdd(sum[8], 1u); }";
    let shader = Arc::new(compile(text, Stage::Compute, 320).unwrap());
    let linked = link(vec![shader], &Wishes::default()).unwrap();
    let module = lower(&linked, Stage::Compute, &Options::default()).unwrap();
    for compile in [Compile::Never, Compile::Always, Compile::WhenWorth] {
        let shader = Shader::new(&module, compile).unwrap();
        shader.expect(1);
        assert_eq!((shader.code.local_size, shader.code.barriers), ([8, 1, 1], 1));
        let (mut sums, mut shared) = ([0u32; 9], vec![0u32; shader.code.shared as usize / 4]);
        let mut parts = [Part::EMPTY; BUFFERS];
        parts[super::code::FIRST_STORAGE as usize] = Part { at: sums.as_mut_ptr().cast(), len: 36 };
        parts[super::code::SHARED as usize] =
            Part { at: shared.as_mut_ptr().cast(), len: shared.len() as u64 * 4 };
        let mut groups: Vec<_> = (0..2u32)
            .map(|g| {
                let mut inputs = [[0; 4]; input::COUNT];
                inputs[input::LIVE as usize] = [TRUE; 4];
                inputs[input::LOCAL as usize] = [0, 1, 2, 3].map(|i| g * 4 + i);
                let mut machine = Machine::default();
                let memory = vec![[0; 4]; shader.prepare(&mut machine)];
                (inputs, memory, machine)
            })
            .collect();
        let mut from = 0;
        loop {
            let mut next = 0;
            for (inputs, memory, machine) in &mut groups {
                let mut outputs = [[0; 4]; output::COUNT];
                let calls = shader.code.calls.as_ptr();
                let frame = Frame::new(
                    inputs.as_ptr(),
                    outputs.as_mut_ptr(),
                    memory.as_mut_ptr(),
                    parts.as_ptr(),
                    calls,
                );
                // SAFETY: all addresses are those of memory with the right size.
                next = unsafe { shader.run(machine, &frame, from) };
            }
            from = next;
            if from == 0 {
                break;
            }
        }
        assert_eq!(sums, [36, 136, 236, 336, 436, 536, 636, 736, 8], "{compile:?}");
    }
}
