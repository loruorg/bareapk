use super::*;

/// Colours that a shader gives at some positions.
fn shade(text: &str, points: &[(f32, f32)]) -> Vec<[f32; 4]> {
    let p = Program::compile(text, Kind::Shader).unwrap_or_else(|e| panic!("{e}\n{text}"));
    run(&RuntimeEffect::new(Arc::new(p)), points)
}

fn run(e: &RuntimeEffect, points: &[(f32, f32)]) -> Vec<[f32; 4]> {
    let e = e.prepare(&Matrix::IDENTITY, &ColorSpace::SRGB, Color::BLACK).unwrap();
    let mut at = Coords::default();
    for (i, p) in points.iter().enumerate() {
        at.x.0[i] = p.0;
        at.y.0[i] = p.1;
    }
    let mut q = Quad::default();
    e.eval(&at, points.len(), &mut q);
    (0..points.len()).map(|i| q.get(i)).collect()
}

/// The value of an expression of the position `p`, as the first four numbers.
fn value(expr: &str, p: (f32, f32)) -> [f32; 4] {
    shade(&format!("half4 main(float2 p) {{ return half4({expr}); }}"), &[p])[0]
}

fn near(a: [f32; 4], b: [f32; 4]) {
    assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3), "{a:?} != {b:?}");
}

#[test]
fn expressions() {
    near(value("p.xy, p.yx * 2.0", (3.0, 4.0)), [3.0, 4.0, 8.0, 6.0]);
    near(value("p.x > 2.0 ? 1.0 : 0.0, p.xy01.zw, -p.y", (3.0, 4.0)), [1.0, 0.0, 1.0, -4.0]);
    near(value("float2x2(1, 2, 3, 4) * p, p * float2x2(1, 2, 3, 4)", (1.0, 10.0)), [31.0, 42.0, 21.0, 43.0]);
    near(value("mix(1.0, 3.0, 0.25), clamp(p.x, 0.0, 1.0), step(3.5, p)", (3.0, 4.0)), [1.5, 1.0, 0.0, 1.0]);
}

#[test]
fn functions_of_the_language() {
    near(value("length(p), dot(p, p), normalize(p)", (3.0, 4.0)), [5.0, 25.0, 0.6, 0.8]);
    near(
        value("fract(p.x), mod(p.x, 2.0), floor(p.y), smoothstep(0.0, 8.0, p.y)", (3.25, 4.0)),
        [0.25, 1.25, 4.0, 0.5],
    );
    near(
        value("cross(float3(1, 0, 0), float3(0, 1, 0)), atan(p.y, p.x)", (1.0, 1.0)),
        [0.0, 0.0, 1.0, std::f32::consts::FRAC_PI_4],
    );
    near(value("pow(p.x, 3.0), exp2(p.x), sqrt(p.y), abs(-p.x)", (2.0, 9.0)), [8.0, 4.0, 3.0, 2.0]);
    near(
        value("inverse(float2x2(2, 0, 0, 4)) * p, reflect(p, float2(0, 1))", (2.0, 4.0)),
        [1.0, 1.0, 2.0, -4.0],
    );
}

#[test]
fn branches_and_loops_go_their_own_way_for_each_pixel() {
    let text = "
        const int COUNT = 5;
        half4 main(float2 p) {
            float sum = 0.0;
            for (int i = 0; i < COUNT; i++) {
                if (float(i) > p.x) break;
                if (i == 1) continue;
                sum += float(i);
            }
            float n = p.y;
            float steps = 0.0;
            while (n > 1.0) { n = n * 0.5; steps++; }
            if (p.x > 2.5) { return half4(sum, steps, 1, 1); } else sum = -sum;
            return half4(sum, steps, 0, 1);
        }";
    let out = shade(text, &[(0.0, 1.0), (2.0, 8.0), (3.0, 9.0), (9.0, 0.0)]);
    assert_eq!(out[0], [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(out[1], [-2.0, 3.0, 0.0, 1.0]);
    assert_eq!(out[2], [5.0, 4.0, 1.0, 1.0]);
    assert_eq!(out[3], [9.0, 0.0, 1.0, 1.0]);
}

#[test]
fn functions_arrays_and_structs() {
    let text = "
        struct Circle { float2 center; float radius; };
        float inside(Circle c, float2 p) { return step(distance(c.center, p), c.radius); }
        void swap(inout float a, inout float b) { float t = a; a = b; b = t; }
        float early(float x) { if (x < 1.0) return 10.0; if (x < 2.0) { return 20.0; } return 30.0; }
        half4 main(float2 p) {
            float w[3];
            w[0] = 1.0; w[1] = 2.0; w[2] = 4.0;
            float total = 0.0;
            for (int i = 0; i < 3; ++i) total += w[i] * p.x;
            float a = p.x, b = p.y;
            swap(a, b);
            Circle c = Circle(float2(1.0, 1.0), 2.0);
            float2 q = p;
            q.xy = q.yx;
            return half4(total, a - b, inside(c, p), early(p.x) + q.x);
        }";
    let out = shade(text, &[(0.5, 1.0), (1.5, 1.0), (5.0, 1.0)]);
    assert_eq!(out[0], [3.5, 0.5, 1.0, 11.0]);
    assert_eq!(out[1], [10.5, -0.5, 1.0, 21.0]);
    assert_eq!(out[2], [35.0, -4.0, 0.0, 31.0]);
}

#[test]
fn long_loops_run_as_loops() {
    let text = "half4 main(float2 p) {
        float s = 0.0;
        for (int i = 0; i < 200; i++) { s += p.x; }
        return half4(s, 0, 0, 1);
    }";
    let p = Program::compile(text, Kind::Shader).unwrap();
    assert!(p.code.insns.len() < 20);
    assert_eq!(shade(text, &[(0.5, 0.0)])[0][0], 100.0);
}

#[test]
fn uniforms_and_children() {
    let text = "
        uniform float2 size;
        uniform int count;
        layout(color) uniform half4 tint;
        uniform shader content;
        uniform float gains[2];
        half4 main(float2 p) { return content.eval(p / size) * tint.a + half4(gains[1], count, 0, 0); }";
    let program = Arc::new(Program::compile(text, Kind::Shader).unwrap());
    let mut e = RuntimeEffect::new(program);
    e.set("size", UniformKind::Float, &[2.0, 2.0]).unwrap();
    e.set("count", UniformKind::Int, &[3.0]).unwrap();
    e.set("tint", UniformKind::Color, &[1.0, 0.0, 0.0, 0.5]).unwrap();
    e.set("gains", UniformKind::Float, &[7.0, 0.25]).unwrap();
    assert_eq!(e.set("nothing", UniformKind::Float, &[1.0]), Err(SetError::Unknown));
    assert_eq!(e.set("size", UniformKind::Float, &[1.0]), Err(SetError::WrongCount { wanted: 2 }));
    assert_eq!(e.set("size", UniformKind::Int, &[1.0, 1.0]), Err(SetError::WrongType));
    assert_eq!(run(&e, &[(1.0, 1.0)])[0], [0.25, 3.0, 0.0, 0.0]);
    let inner = Program::compile("half4 main(float2 p) { return half4(p, 0, 1); }", Kind::Shader).unwrap();
    let inner = Shader::Runtime(Arc::new(RuntimeEffect::new(Arc::new(inner))), Matrix::scale(0.5, 0.5));
    e.set_child("content", Child::Shader(inner)).unwrap();
    assert_eq!(run(&e, &[(1.0, 3.0)])[0], [0.75, 4.5, 0.0, 0.5]);
}

#[test]
fn filters_and_blenders() {
    let f = Program::compile("half4 main(half4 c) { return c.bgra; }", Kind::ColorFilter).unwrap();
    let mut q = Quad::splat([0.1, 0.2, 0.3, 1.0]);
    RuntimeEffect::new(Arc::new(f)).filter(&mut q, 5, &ColorSpace::SRGB);
    assert_eq!(q.get(4), [0.3, 0.2, 0.1, 1.0]);
    let b = Program::compile("half4 main(half4 s, half4 d) { return s + d; }", Kind::Blender).unwrap();
    let d = Quad::splat([0.5; 4]);
    let b = RuntimeEffect::new(Arc::new(b)).prepare(&Matrix::IDENTITY, &ColorSpace::SRGB, Color::BLACK);
    b.unwrap().blend(&mut q, &d, 5);
    near(q.get(0), [0.8, 0.7, 0.6, 1.5]);
}

#[test]
fn errors_name_the_line() {
    let fails = |t: &str| Program::compile(t, Kind::Shader).unwrap_err();
    let e = fails("half4 main(float2 p) {\n  return half4(foo);\n}");
    assert_eq!((e.line, e.text.contains("foo")), (2, true));
    assert!(fails("float x;").text.contains("main"));
    assert!(fails("half4 main(float2 p) { return p; }").text.contains("cannot be used"));
    assert!(fails("half4 main(float2 p) { return half4(1.0, 2.0); }").text.contains("values"));
    assert!(fails("half4 main(float2 p) { p.x = ; }").text.contains("unexpected"));
    assert!(
        fails("float f(float x) { return f(x); } half4 main(float2 p) { return half4(f(p.x)); }")
            .text
            .contains("calls itself")
    );
    assert!(
        fails(&format!("half4 main(float2 p) {{ return {}p.x; }}", "(".repeat(5000))).text.contains("nested")
    );
}
