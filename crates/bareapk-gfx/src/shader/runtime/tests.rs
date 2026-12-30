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
    let colors = || {
        let mut q = Quad::default();
        e.eval(&at, points.len(), &mut q);
        (0..points.len()).map(|i| q.get(i)).collect::<Vec<_>>()
    };
    let slow = colors();
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    {
        e.program.warm.finish(&e.program.code, e.program.bank.len());
        assert_eq!(slow, colors(), "machine code gives other colours");
    }
    slow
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

/// A blur along one axis as apps write it: samples between two pixels, in pairs, and none from outside of an area. So the
/// pixels near the border of the area have other weights.
const BLUR: &str = "
    uniform shader content;
    uniform float radius;
    uniform float2 way;
    uniform float4 area;
    uniform shader strength;
    const float MOST = 60.0;

    half4 look(float2 at, bool inside) {
        return content.eval(inside ? clamp(at, area.xy + 0.5, area.zw - 0.5) : at);
    }

    half4 main(float2 p) {
        float r = floor(radius * strength.eval(p).a + 0.5);
        float sigma = max(r / 2.0, 1.0);
        bool inside = all(greaterThanEqual(p, area.xy - 20.0)) && all(lessThanEqual(p, area.zw + 20.0));
        half4 sum = look(p, inside);
        float weights = 1.0;
        for (float i = 1.0; i < MOST; i += 2.0) {
            if (i < r) {
                float a = exp(-0.5 * i * i / (sigma * sigma));
                float b = exp(-0.5 * (i + 1.0) * (i + 1.0) / (sigma * sigma));
                float2 away = way * (i + b / (a + b));
                float2 at = p - away;
                if (at.x >= area.x && at.y >= area.y) {
                    sum += (a + b) * look(at, inside);
                    weights += a + b;
                }
                at = p + away;
                if (at.x <= area.z && at.y <= area.w) {
                    sum += (a + b) * look(at, inside);
                    weights += a + b;
                }
            }
        }
        return sum / weights;
    }";

fn noise(width: u32, height: u32) -> crate::bitmap::Bitmap {
    let mut state = 1u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    let bytes: Vec<u8> = (0..width * height)
        .flat_map(|_| {
            let a = next() as u16;
            [next(), next(), next(), 255].map(|c| (c as u16 * a / 255) as u8)
        })
        .collect();
    crate::bitmap::Bitmap::from_bytes(crate::bitmap::ImageInfo::rgba(width, height), &bytes).unwrap()
}

/// A program for a target that is moved, with a picture in it.
fn blur(radius: f32, way: [f32; 2], place: (f32, f32), strength: Shader) -> RuntimeEffect {
    use crate::shader::{Filter, TileMode};
    let mut e = RuntimeEffect::new(Arc::new(Program::compile(BLUR, Kind::Shader).unwrap()));
    let content = Shader::Image {
        bitmap: noise(90, 70),
        tile: (TileMode::Decal, TileMode::Clamp),
        filter: Filter::Linear,
        local: Matrix::translate(place.0, place.1),
    };
    e.set("radius", UniformKind::Float, &[radius]).unwrap();
    e.set("way", UniformKind::Float, &way).unwrap();
    e.set("area", UniformKind::Float, &[10.0, 12.0, 80.0, 60.0]).unwrap();
    e.set_child("content", Child::Shader(content)).unwrap();
    e.set_child("strength", Child::Shader(strength)).unwrap();
    e
}

/// The largest difference between the fast way and the program itself, and how many blocks took the fast way.
fn compare(e: &RuntimeEffect, matrix: &Matrix) -> (f32, usize) {
    let fast = e.prepare(matrix, &ColorSpace::SRGB, Color::BLACK).unwrap();
    let mut slow = e.prepare(matrix, &ColorSpace::SRGB, Color::BLACK).unwrap();
    slow.known = None;
    let (mut worst, mut blocks) = (0.0f32, 0);
    for y in (-30..110).step_by(3) {
        for x in (-70..130).step_by(29) {
            let mut at = Coords::default();
            at.pixels(x, y);
            let (mut a, mut b) = (Quad::default(), Quad::default());
            blocks += usize::from(fast.add_samples(&at.mapped(&fast.matrix), N, &mut a));
            fast.eval(&at, N, &mut a);
            slow.eval(&at, N, &mut b);
            for i in 0..N {
                let far = a.get(i).iter().zip(b.get(i)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                worst = worst.max(far);
            }
        }
        let mut row = vec![[0; 4]; 200];
        if fast.bytes(-70, y, &mut row) {
            for (i, pixels) in row.chunks(N).enumerate() {
                let (mut at, mut b) = (Coords::default(), Quad::default());
                at.pixels(-70 + (i * N) as i32, y);
                slow.eval(&at, N, &mut b);
                let far = |(k, p): (usize, &[u8; 4])| {
                    let far = p.iter().zip(b.get(k)).map(|(p, b)| (f32::from(*p) / 255.0 - b).abs());
                    far.fold(0.0, f32::max)
                };
                // Half a step of a pixel is rounding.
                let far = pixels.iter().enumerate().map(far).fold(0.0, f32::max);
                worst = worst.max(far - 0.5 / 255.0);
            }
        }
    }
    (worst, blocks)
}

#[test]
fn a_blur_in_a_loop_becomes_a_list_of_samples() {
    let full = || Shader::Color(Color::WHITE, ColorSpace::SRGB);
    for radius in [0.0, 1.0, 7.4, 31.0, 58.0] {
        for way in [[1.0, 0.0], [0.0, 1.0], [0.5, 1.0]] {
            for place in [(0.0, 0.0), (5.0, -3.0), (0.25, 7.5)] {
                let e = blur(radius, way, place, full());
                let (worst, blocks) = compare(&e, &Matrix::translate(3.0, -8.0));
                // Limits that do not lie on pixels of a moved picture need the program, and so do slanted ways, which have
                // too many different pixels.
                let program = place.0.fract() != 0.0 || way[0] * way[1] != 0.0;
                assert!(program || blocks > 300, "{radius} {way:?} {place:?}: {blocks}");
                // A quarter of the smallest step of a pixel.
                assert!(worst < 1e-3, "{radius} {way:?} {place:?}: {worst}");
            }
        }
    }
}

#[test]
fn a_blur_that_changes_from_pixel_to_pixel_stays_a_program() {
    use crate::shader::TileMode;
    use crate::shader::gradient::{Gradient, GradientKind};
    let kind = GradientKind::Linear { from: crate::geom::pt(0.0, 0.0), to: crate::geom::pt(90.0, 0.0) };
    let colors = [Color::BLACK, Color::TRANSPARENT];
    let g = Gradient::new(kind, &colors, &[], ColorSpace::SRGB, TileMode::Clamp).unwrap();
    let e = blur(30.0, [1.0, 0.0], (0.0, 0.0), Shader::Gradient(Arc::new(g), Matrix::IDENTITY));
    assert_eq!(compare(&e, &Matrix::IDENTITY), (0.0, 0));
    // A target that is turned or scaled reads no rows.
    let e = blur(30.0, [1.0, 0.0], (0.0, 0.0), Shader::Color(Color::WHITE, ColorSpace::SRGB));
    assert_eq!(compare(&e, &Matrix::scale(0.5, 0.5)).1, 0);
}

#[test]
fn a_blur_that_grows_from_row_to_row_has_a_list_for_each() {
    use crate::shader::TileMode;
    use crate::shader::gradient::{Gradient, GradientKind};
    let kind = GradientKind::Linear { from: crate::geom::pt(0.0, 15.0), to: crate::geom::pt(0.0, 50.0) };
    let colors = [Color::TRANSPARENT, Color::BLACK];
    let g = Arc::new(Gradient::new(kind, &colors, &[], ColorSpace::SRGB, TileMode::Clamp).unwrap());
    for way in [[1.0, 0.0], [0.0, 1.0]] {
        let mut e = blur(25.0, way, (0.0, 0.0), Shader::Gradient(g.clone(), Matrix::IDENTITY));
        e.set("area", UniformKind::Float, &[0.0, 12.0, 90.0, 60.0]).unwrap();
        let (worst, blocks) = compare(&e, &Matrix::translate(2.0, 1.0));
        assert!(worst < 1e-3, "{way:?}: {worst}");
        // Along a row the pixels near both ends have other lists, and here that is nearly all of them. The other way each of
        // the 47 rows has one block inside of the area.
        assert!(way[0] > 0.0 || blocks > 40, "{way:?}: {blocks}");
        let fast = e.prepare(&Matrix::IDENTITY, &ColorSpace::SRGB, Color::BLACK).unwrap();
        assert!(fast.bytes(0, 30, &mut [[0; 4]; 90]), "{way:?}");
    }
}

#[test]
fn a_blur_can_end_between_two_pixels() {
    use crate::shader::TileMode;
    use crate::shader::gradient::{Gradient, GradientKind};
    let kind = GradientKind::Linear { from: crate::geom::pt(0.0, 15.0), to: crate::geom::pt(0.0, 50.0) };
    let colors = [Color::TRANSPARENT, Color::BLACK];
    let g = Arc::new(Gradient::new(kind, &colors, &[], ColorSpace::SRGB, TileMode::Clamp).unwrap());
    let grows = Shader::Gradient(g, Matrix::IDENTITY);
    let full = Shader::Color(Color::WHITE, ColorSpace::SRGB);
    for (way, area) in [([0.0, 1.0], [0.0, 12.25, 90.0, 60.613]), ([1.0, 0.0], [10.4, 12.0, 79.7, 60.0])] {
        for strength in [&full, &grows] {
            let mut e = blur(25.0, way, (0.0, 0.0), strength.clone());
            e.set("area", UniformKind::Float, &area).unwrap();
            let (worst, blocks) = compare(&e, &Matrix::translate(2.0, 1.0));
            assert!(worst < 1e-3, "{way:?} {strength:?}: {worst}");
            assert!(way[0] > 0.0 || blocks > 40, "{way:?} {strength:?}: {blocks}");
        }
    }
}

#[test]
fn the_same_text_gives_the_same_program() {
    let text = "half4 main(float2 p) { return half4(0.123, p.x, 0, 1); }";
    let first = Program::shared(text, Kind::Shader).unwrap();
    assert!(Arc::ptr_eq(&first, &Program::shared(text, Kind::Shader).unwrap()));
    assert!(Program::shared("half4 main(float2 p) { return q; }", Kind::Shader).is_err());
}

#[test]
fn a_program_that_reads_its_own_pixel_is_known() {
    let in_place = |body: &str| {
        let text = format!("uniform shader content; uniform float k; half4 main(float2 p) {{ {body} }}");
        Program::compile(&text, Kind::Shader).unwrap().reads_in_place("content")
    };
    assert!(in_place("return content.eval(p) * k;"));
    assert!(in_place("float2 q = p; half4 c = content.eval(q); if (c.a > k) { c = -c; } return c;"));
    assert!(in_place("return half4(k);"));
    assert!(!in_place("return content.eval(p + 1.0);"));
    assert!(!in_place("return content.eval(p.yx);"));
    assert!(!in_place("float2 q = p; q.x += k; return content.eval(q);"));
    assert!(!in_place(
        "half4 c = half4(0); for (int i = 0; i < 90; i++) { c += content.eval(p); p.x += k; } return c;"
    ));
}

#[test]
fn a_program_that_only_scales_a_picture_is_the_picture() {
    use crate::shader::{Filter, Prepared, TileMode};
    let effect = |body: &str| {
        let text = format!(
            "uniform shader content; uniform float2 scale; uniform float2 origin; half4 main(float2 p) {{ {body} }}"
        );
        let mut e = RuntimeEffect::new(Program::shared(&text, Kind::Shader).unwrap());
        let content = Shader::Image {
            bitmap: noise(40, 30),
            tile: (TileMode::Clamp, TileMode::Decal),
            filter: Filter::Linear,
            local: Matrix::translate(2.0, 0.0),
        };
        e.set("scale", UniformKind::Float, &[2.5, 3.0]).unwrap();
        e.set("origin", UniformKind::Float, &[-4.0, 7.0]).unwrap();
        e.set_child("content", Child::Shader(content)).unwrap();
        e
    };
    let prepared = |e: &RuntimeEffect, m: &Matrix| {
        Shader::Runtime(Arc::new(e.clone()), Matrix::IDENTITY)
            .prepare(m, &ColorSpace::SRGB, Color::BLACK)
            .unwrap()
    };
    let e = effect("return content.eval((p - origin) / scale);");
    for m in [Matrix::IDENTITY, Matrix::rotate(20.0), Matrix::scale(0.4, 1.0)] {
        let picture = prepared(&e, &m);
        assert!(matches!(picture, Prepared::Image(_)));
        let program = e.prepare(&m.invert().unwrap(), &ColorSpace::SRGB, Color::BLACK).unwrap();
        for y in -20..110 {
            let mut at = Coords::default();
            at.pixels(-9, y);
            let (mut a, mut b) = (Quad::default(), Quad::default());
            picture.eval(&at, N, &mut a);
            program.eval(&at, N, &mut b);
            for i in 0..N {
                let near = a.get(i).iter().zip(b.get(i)).all(|(a, b)| (a - b).abs() < 2e-3);
                assert!(near, "{m:?} {i},{y}: {:?} {:?}", a.get(i), b.get(i));
            }
        }
    }
    for other in [
        "return content.eval(p.yx);",
        "return content.eval(p).bgra;",
        "return content.eval(p) * 0.5;",
        "return content.eval(max(p, origin));",
        "return p.x < origin.x ? half4(0) : content.eval(p);",
        "return content.eval(p) + content.eval(p / scale) * 0.0;",
    ] {
        assert!(matches!(prepared(&effect(other), &Matrix::IDENTITY), Prepared::Runtime(_)), "{other}");
    }
}
