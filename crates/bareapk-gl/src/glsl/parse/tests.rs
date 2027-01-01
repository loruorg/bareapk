use crate::glsl::tree::{ExprKind, Shader, Statement, Storage};
use crate::glsl::{Failure, Stage, compile};

fn fragment(text: &str) -> Result<Shader, Failure> {
    compile(text, Stage::Fragment, 320)
}

/// A shader of version 3.00 with this text in `main`.
fn in_main(text: &str) -> Result<Shader, Failure> {
    let head = "#version 300 es\nprecision highp float;\nuniform vec4 u; uniform int n; uniform sampler2D s;\n\
        in vec4 v; out vec4 color; struct S { float a; vec2 b; };\n";
    fragment(&format!("{head}void main() {{ {text} }}"))
}

/// The value of a constant expression.
fn value(text: &str) -> Vec<f32> {
    let shader = in_main(&format!("return; float x = float({text}); x;")).unwrap();
    let code = shader.code.get(shader.stage).unwrap();
    let body = code.functions[shader.main as usize].body.as_ref().unwrap();
    let Statement::Declare(_, Some(e)) = &body[1] else { panic!("{body:?}") };
    let ExprKind::Constant(v) = &e.kind else { panic!("{text} is no constant: {e:?}") };
    v.iter().map(|v| f32::from_bits(*v)).collect()
}

#[test]
fn constants_are_calculated() {
    assert_eq!(value("1.0 + 2.0 * 3.0"), [7.0]);
    assert_eq!(value("(7 / 2) << 1"), [6.0]);
    assert_eq!(value("vec3(1.0, vec2(2.0, 3.0)).zyx.y"), [2.0]);
    assert_eq!(value("mat2(2.0)[1][1]"), [2.0]);
    assert_eq!(value("float[](4.0, 5.0)[1]"), [5.0]);
    assert_eq!(value("S(1.0, vec2(8.0)).b.y"), [8.0]);
    assert_eq!(value("dot(vec2(1.0, 2.0), vec2(3.0, 4.0))"), [11.0]);
    assert_eq!(value("true ? 3u : 4u"), [3.0]);
    assert_eq!(value("float[3](1.0, 2.0, 3.0).length()"), [3.0]);
}

#[test]
fn a_common_shader_of_version_1_is_read() {
    let text = "#extension GL_OES_EGL_image_external : require\n#ifdef GL_ES\nprecision mediump float;\n#endif\n\
        varying vec2 v_uv; uniform sampler2D u_texture; uniform samplerExternalOES video; uniform vec4 colors[4];\n\
        vec4 pick(sampler2D t, in vec2 at, inout float k) { k *= 2.0; return texture2D(t, at) * k; }\n\
        void main() { float k = 0.5; vec4 c = vec4(0); for (int i = 0; i < 4; ++i) { if (i == 2) continue;\n\
        c += colors[i]; } gl_FragColor = pick(u_texture, v_uv, k) * c + texture2D(video, gl_PointCoord); }";
    let shader = fragment(text).unwrap();
    let names: Vec<_> = shader.variables.iter().filter(|v| v.used).map(|v| &*v.name).collect();
    for name in ["v_uv", "u_texture", "video", "colors", "gl_FragColor", "gl_PointCoord"] {
        assert!(names.contains(&name), "{name}");
    }
}

#[test]
fn older_versions_leave_more_words_to_the_shader() {
    let with = |version: &str, name: &str| {
        let head = format!("#version {version}\nprecision mediump float;\n");
        fragment(&format!(
            "{head}void main() {{ lowp vec4 {name} = vec4(1.0); {name} *= 2.0; {name}.x = 3.0; }}"
        ))
    };
    for name in ["sample", "buffer", "shared", "smooth", "layout", "filter", "patch"] {
        assert!(with("100", name).is_ok(), "{name}");
        assert!(with("310 es", name).is_err() && with("320 es", name).is_err(), "{name}");
        assert_eq!(with("300 es", name).is_ok(), matches!(name, "buffer" | "shared"), "{name}");
    }
    for name in ["flat", "input", "sampler3D", "switch", "volatile", "varying", "asm"] {
        assert!(with("100", name).is_err() && with("300 es", name).is_err(), "{name}");
    }
}

#[test]
fn blocks_and_layouts_are_read() {
    let text = "#version 310 es\nlayout(local_size_x = 4, local_size_y = 2) in;\n\
        layout(std140, binding = 2) uniform Camera { mat4 view; layout(row_major) mat3 n; } camera[2];\n\
        layout(std430, binding = 1) buffer Data { uint count; vec2 list[]; };\n\
        layout(r32f, binding = 0) writeonly uniform highp image2D picture; shared uint total;\n\
        void main() { uint i = gl_LocalInvocationIndex; atomicAdd(total, 1u); barrier();\n\
        if (int(i) < list.length()) list[i] = camera[1].view[0].xy; atomicMax(count, i);\n\
        imageStore(picture, ivec2(gl_GlobalInvocationID.xy), vec4(1.0)); }";
    let shader = compile(text, Stage::Compute, 310).unwrap();
    assert_eq!(shader.local_size, [4, 2, 1]);
    let camera = shader.variables.iter().find(|v| &*v.name == "camera").unwrap();
    assert_eq!((camera.block.as_deref(), camera.layout.binding), (Some("Camera"), Some(2)));
    assert!(shader.variables.iter().any(|v| v.storage == Storage::Buffer && v.ty.is_unsized()));
}

#[test]
fn wrong_programs_are_refused() {
    let bad = [
        "vec4 x = 1.0;",
        "int i = 1.0;",
        "float f = 1;",
        "u = vec4(1.0);",
        "v.x = 1.0;",
        "vec2 a; a.xx = vec2(1.0);",
        "vec2 a; a.z;",
        "unknown;",
        "float f; f();",
        "bool b = 1.0 < vec2(1.0);",
        "if (1) {}",
        "break;",
        "const float c = v.x;",
        "float a[2]; a[2] = 1.0;",
        "vec4 t = texture(s, 1.0);",
        "return 1.0;",
        "switch (n) { case 1: case 1: break; }",
        "switch (n) { color = u; case 1: break; }",
        "switch (n) { case 1: }",
        "int gl_x;",
        "float for;",
        "float f; float f;",
        "mat3 m = mat3(1.0, 2.0);",
        "vec2 a = vec2(1.0, 2.0, 3.0);",
        "S s = S(1.0);",
        "sampler2D t;",
        "float f = 1.0",
        "uvec2 a = uvec2(1) % ivec2(2);",
        "color = 1.0 + u.xy;",
    ];
    for text in bad {
        assert!(in_main(text).is_err(), "{text}");
    }
    let whole = [
        "void main() { float x; }",
        "precision highp float; void main() { f(); } void f() {}",
        "precision highp float; void f(); void main() { f(); }",
        "precision highp float; void f() { f(); } void main() { f(); }",
        "precision highp float; void g(); void f() { g(); } void g() { f(); } void main() { f(); }",
        "precision highp float; int main() { return 1; }",
        "#version 300 es\nprecision highp float; in int x; out vec4 c; void main() { c = vec4(x); }",
        "#version 300 es\nprecision highp float; float sin(float x) { return x; } void main() {}",
        "#version 300 es\nprecision highp float; out vec4 a; out vec4 b; void main() {}",
        "precision highp float; void main() { gl_FragColor = vec4(1); gl_FragData[0] = vec4(1); }",
        "precision highp float; void f() { gl_FragColor = vec4(1); } void main() { gl_FragData[0] = vec4(1); }",
        "precision highp float; mediump uniform float x; void main() {}",
        "void f(mediump in float x) {} void main() {}",
        "uniform lowp float u; void main() { const lowp float x = u; }",
        "invariant uniform mediump float x; void main() {}",
        "#version 300 es\nprecision highp float; in invariant float x; void main() {}",
        "#version 300 es\nuniform B { invariant highp vec4 x; }; void main() {}",
        "#version 310 es\nuniform highp samplerBuffer b; void main() {}",
        "#version 310 es\nlayout(blend_support_screen) out; void main() {}",
        "#version 300 es\nuniform B { layout(std140) highp vec4 x; }; void main() {}",
        "#version 300 es\nuniform B { highp vec4 x; }; void B() {} void main() {}",
        "#version 300 es\nuniform B { highp vec4 x; } B; void main() {}",
        "#version 300 es\nstruct S { highp float x[2]; }; in S s; void main() {}",
        "precision highp float; void main() { int x = 5 % 2; }",
        "#version 310 es\nlayout(std430) uniform; void main() {}",
        "#version 310 es\nuniform highp atomic_uint a; void main() {}",
        "#version 310 es\nlayout(binding = 99) uniform highp atomic_uint; void main() {}",
        "#version 320 es\nprecision highp float; struct S { vec4 x; }; in S s; out vec4 c;\n\
         void main() { c = interpolateAtCentroid(s.x); }",
    ];
    for text in whole {
        assert!(fragment(text).is_err(), "{text}");
    }
}

#[test]
fn a_barrier_stands_alone() {
    let shader = |text: &str| {
        let head = "#version 320 es\nlayout(vertices = 3) out;\n";
        compile(&format!("{head}{text}"), Stage::TessControl, 320)
    };
    assert!(shader("void main() { barrier(); { barrier(); } }").is_ok());
    for text in [
        "void main() { if (gl_InvocationID == 0) barrier(); }",
        "void main() { for (;;) { barrier(); break; } }",
        "void main() { return; barrier(); }",
        "void f() { barrier(); } void main() { f(); }",
    ] {
        assert!(shader(text).is_err(), "{text}");
    }
}

#[test]
fn right_programs_are_taken() {
    let good = [
        "float a[2] = float[2](1.0, 2.0); float b[2] = a; bool same = a == b;",
        "float x = (1.0, 2.0); x++; --x; x += 1.0;",
        "mat3 m = mat3(u, v, 1.0); vec3 r = m * u.xyz; r *= m; m *= 2.0; mat2x3 k = mat2x3(m);",
        "ivec2 i = ivec2(3, 4) << 2u; i %= 3; i = -i;",
        "switch (n) { case 0: case 1: color = u; break; default: discard; }",
        "do { if (n > 1) break; } while (true); while (bool b = n > 0) { continue; }",
        "for (;;) { break; } for (int i = 0, j = 1; i < j; i++, j--) ;",
        "float f = 1.0; { float f = f; f = 2.0; } int S = 1; S += 1;",
        "color = n > 1 ? u : v; vec4 t = textureLod(s, u.xy, 0.0);",
        "const float k[2] = float[](1.0, 2.0); color = vec4(k[n]);",
        "color.zy = u.st; color[n] = 1.0; color = vec4(mat2(1.0));",
        "float w; float x = modf(u.x, w); uint p = packHalf2x16(u.xy);",
    ];
    for text in good {
        if let Err(e) = in_main(text) {
            panic!("{text}: {e}");
        }
    }
}

#[test]
fn deep_text_is_refused() {
    let text = format!("float x = {}1.0{};", "(".repeat(100_000), ")".repeat(100_000));
    assert!(in_main(&text).is_err());
    assert!(in_main(&"{".repeat(100_000)).is_err());
    assert!(in_main(&format!("float x = {}1.0;", "-".repeat(100_001))).is_err());
}

#[test]
fn a_compute_shader_has_rules_of_its_own() {
    let of = |before: &str| {
        let text = format!("#version 310 es\n{before}\nvoid main() {{}}");
        compile(&text, Stage::Compute, 320).map(|s| s.local_size)
    };
    let size = "layout(local_size_x = 4, local_size_y = 2) in;";
    assert_eq!(of(&format!("{size}\n{size}")).unwrap(), [4, 2, 1]);
    for wrong in [
        &format!("{size}\nlayout(local_size_x = 8) in;"),
        &format!("{size}\nout mediump vec4 color;"),
        &format!("{size}\nuvec3 gl_WorkGroupID;"),
        &format!("{size}\nlayout(binding = 1) buffer;"),
        &format!("{size}\nbuffer Data {{ layout(binding = 1) vec4 a; }};"),
    ] {
        assert!(of(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_patch_has_rules_of_its_own() {
    let of = |stage, before: &str| {
        let text = format!("#version 320 es\nprecision highp float;\n{before}\nvoid main() {{}}");
        compile(&text, stage, 320).map(|_| ()).map_err(|e| e.to_string())
    };
    let control = "layout(vertices = 3) out;";
    assert_eq!(of(Stage::TessControl, &format!("{control} {control} patch out float a;")), Ok(()));
    assert!(of(Stage::TessControl, &format!("{control} patch in float a;")).is_err());
    assert!(of(Stage::TessControl, &format!("{control} layout(vertices = 4) out;")).is_err());
    assert!(of(Stage::Fragment, "patch in float a;").is_err());
    assert!(of(Stage::Vertex, "uniform Block { layout(other) float a; };").is_err());
}
