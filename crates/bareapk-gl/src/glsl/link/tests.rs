use std::sync::Arc;

use super::{Linked, Place, Source, Wishes, link};
use crate::glsl::{Stage, compile};

fn program(vertex: &str, fragment: &str, wishes: &Wishes) -> Result<Linked, String> {
    let one =
        |text: &str, stage| Arc::new(compile(text, stage, 320).unwrap_or_else(|e| panic!("{e}\n{text}")));
    link(vec![one(fragment, Stage::Fragment), one(vertex, Stage::Vertex)], wishes)
}

const HEAD: &str = "#version 300 es\nprecision highp float;\n";

fn modern(vertex: &str, fragment: &str) -> Result<Linked, String> {
    let fragment = format!("{HEAD}out vec4 color;\n{fragment}");
    program(&format!("{HEAD}{vertex}"), &fragment, &Wishes::default())
}

#[test]
fn uniforms_have_names_and_places() {
    let linked = modern(
        "struct L { vec3 at; float k[2]; sampler2D map; }; uniform L lights[2]; uniform mat4 m; uniform float unused;\n\
         void main() { gl_Position = m * vec4(lights[1].at * lights[0].k[1] + texture(lights[0].map, vec2(0)).xyz, 1); }",
        "uniform mat4 m; uniform sampler2D t; void main() { color = m[0] + texture(t, vec2(0)); }",
    )
    .unwrap();
    let list: Vec<_> =
        linked.uniforms.iter().map(|u| (&*u.name, u.count, u.offset, u.location.unwrap(), u.slot)).collect();
    let wanted = [
        ("lights[0].at", 1, 0, 0, 0),
        ("lights[0].k[0]", 2, 16, 1, 0),
        ("lights[0].map", 1, 48, 3, 0),
        ("lights[1].at", 1, 48, 4, 1),
        ("lights[1].k[0]", 2, 64, 5, 1),
        ("lights[1].map", 1, 96, 7, 1),
        ("m", 1, 96, 8, 2),
        ("t", 1, 160, 9, 2),
    ];
    assert_eq!(list, wanted);
    assert_eq!(linked.samplers.len(), 3);
    let m = &linked.uniforms[6];
    assert!(m.stages.has(Stage::Vertex) && m.stages.has(Stage::Fragment));
    assert_eq!(linked.locations[2], Some((1, 1)));
}

#[test]
fn blocks_are_shared_between_stages() {
    let block = "layout(std140) uniform Camera { mat4 view; vec3 at; float k[2]; } camera;";
    let linked = modern(
        &format!("{block} void main() {{ gl_Position = camera.view[0]; }}"),
        &format!("{block} void main() {{ color = camera.view[1]; }}"),
    )
    .unwrap();
    assert_eq!((linked.blocks.len(), linked.blocks[0].size), (1, 112));
    let names: Vec<_> = linked.uniforms.iter().map(|u| (&*u.name, u.offset, u.array_stride)).collect();
    assert_eq!(names, [("Camera.view", 0, 0), ("Camera.at", 64, 0), ("Camera.k[0]", 80, 16)]);
    let other = "layout(std140) uniform Camera { mat4 view; vec4 at; } camera;";
    let refused = modern(
        &format!("{block} void main() {{ gl_Position = camera.view[0]; }}"),
        &format!("{other} void main() {{ color = camera.view[1]; }}"),
    );
    assert!(refused.unwrap_err().contains("Camera"));
}

#[test]
fn varyings_fill_locations() {
    let vertex = "out vec2 a; out vec2 b; out float c; out vec3 d; flat out int e; out vec4 unused; out mat2 f;\n\
        void main() { a = b = vec2(1); c = 1.0; d = vec3(1); e = 1; gl_Position = vec4(1); }";
    let fragment = "in vec2 a; in vec2 b; in float c; in vec3 d; flat in int e; in mat2 f;\n\
        void main() { color = vec4(a, b) + vec4(d, c) + float(e) + f[0].x; }";
    let linked = modern(vertex, fragment).unwrap();
    let highest = linked.varyings.iter().map(|s| s.location).max();
    assert_eq!(highest, Some(3), "{:?}", linked.varyings);
    assert!(modern("void main() {}", "in vec4 v; void main() { color = v; }").is_err());
    assert!(modern("out vec3 v; void main() {}", "in vec4 v; void main() { color = v; }").is_err());
    assert!(modern("void main() {}", "in vec4 v; void main() { color = vec4(1); }").is_ok());
}

#[test]
fn the_first_attribute_that_is_used_has_the_first_location() {
    let vertex = "attribute vec2 uv; attribute vec4 color; attribute vec3 at; varying vec4 c; varying vec2 t;\n\
        vec4 place() { return vec4(at, 1); } void main() { gl_Position = place() + place(); t = uv; c = color; }";
    let linked = program(vertex, "void main() {}", &Wishes::default()).unwrap();
    let mut places: Vec<_> = linked.attributes.iter().map(|a| (a.location.unwrap(), &*a.name)).collect();
    places.sort_unstable();
    assert_eq!(places, [(0, "at"), (1, "uv"), (2, "color")]);
}

#[test]
fn attributes_and_captures_are_found() {
    let wishes = Wishes {
        attributes: [("normal".to_owned(), 3)].into(),
        captured: vec!["gl_Position".into(), "list[1]".into()],
        ..Wishes::default()
    };
    let vertex = "attribute vec3 normal; attribute vec4 at; attribute mat4 m; varying vec2 list[2];\n\
        void main() { list[0] = list[1] = normal.xy; gl_Position = m * at; }";
    let linked = program(vertex, "void main() {}", &wishes).unwrap();
    let mut places: Vec<_> = linked.attributes.iter().map(|a| (&*a.name, a.location.unwrap())).collect();
    places.sort_unstable();
    assert_eq!(places, [("at", 0), ("m", 4), ("normal", 3)]);
    assert_eq!(linked.captured[0].source, Source::Position);
    let Source::Slots(slots) = &linked.captured[1].source else { panic!("{:?}", linked.captured) };
    assert_eq!((slots.len(), slots[0].component), (1, 2));
    let list = linked.shaders[0].variables.iter().position(|v| &*v.name == "list").unwrap();
    assert!(matches!(linked.place(Stage::Vertex, list as u32), Some(Place::Slots(s)) if s.len() == 2));
}

#[test]
fn code_comes_back_from_the_text() {
    let vertex = "#version 300 es\nin vec4 at; float half_of(float v) { return v * 0.5; } float start = 2.0;\n\
        void main() { gl_Position = at * half_of(start); }";
    // Long texts are packed.
    let vertex = format!("{vertex}\n{}", "// This line says nothing.\n".repeat(200));
    let linked = program(&vertex, "#version 300 es\nvoid main() {}", &Wishes::default()).unwrap();
    let shader = linked.shader(Stage::Vertex).unwrap();
    let before = format!("{:?}", shader.code.get(Stage::Vertex).unwrap());
    linked.forget_code();
    assert_eq!(format!("{:?}", shader.code.get(Stage::Vertex).unwrap()), before);
}

#[test]
fn separate_programs_must_fit_exactly() {
    let link = |vertex: &str, fragment: &str| {
        let vertex = format!("#version 310 es\nprecision mediump float; {vertex} void main() {{}}");
        let fragment = format!("#version 310 es\nprecision mediump float; {fragment} void main() {{}}");
        let wishes = Wishes { borders: vec![Stage::Fragment], ..Wishes::default() };
        program(&vertex, &fragment, &wishes).map(drop)
    };
    assert_eq!(link("out vec2 a; centroid out highp float b;", "in highp float b; in vec2 a;"), Ok(()));
    let refused = [
        ("out vec2 a;", "", "does not read"),
        ("", "in vec2 a;", "does not write"),
        ("out vec2 a;", "in highp vec2 a;", "another precision"),
        ("flat out vec2 a;", "in vec2 a;", "flat in one program"),
        ("struct S { lowp float a; }; out S s;", "struct S { float a; }; in S s;", "another precision"),
    ];
    for (vertex, fragment, reason) in refused {
        let text = link(vertex, fragment).unwrap_err();
        assert!(text.contains(reason), "{vertex} {fragment}: {text}");
    }
}

#[test]
fn locations_of_unused_uniforms_count() {
    let vertex =
        "#version 310 es\nlayout(location = 2) uniform vec4 a[3]; void main() { gl_Position = a[1]; }";
    let fragment = |at: u32| {
        format!(
            "#version 310 es\nprecision mediump float; layout(location = {at}) uniform float b; void main() {{}}"
        )
    };
    assert!(program(vertex, &fragment(5), &Wishes::default()).is_ok());
    let text = program(vertex, &fragment(4), &Wishes::default()).unwrap_err();
    assert!(text.contains("the same location"), "{text}");
}

#[test]
fn a_shader_with_too_many_blocks_is_named() {
    let of = |count: usize| {
        let blocks: String = (0..count).map(|i| format!("uniform B{i} {{ vec4 v{i}; }};\n")).collect();
        let sum: Vec<String> = (0..count).map(|i| format!("v{i}")).collect();
        let fragment = format!("{blocks}void main() {{ color = {}; }}", sum.join(" + "));
        modern("void main() { gl_Position = vec4(0); }", &fragment)
    };
    assert_eq!(of(16).unwrap().blocks.len(), 16);
    let text = of(17).map(|_| ()).unwrap_err();
    assert_eq!(text, "the fragment shader has 17 uniform blocks, and 16 are possible");
}

#[test]
fn blocks_are_named_in_one_way() {
    let of = |vertex: &str, fragment: &str| {
        let vertex = format!("{vertex} void main() {{ gl_Position = vec4(1); }}");
        modern(&vertex, &format!("{fragment} void main() {{ color = vec4(1); }}")).map(|_| ())
    };
    let (plain, named) = ("uniform A { vec4 a; };", "uniform A { vec4 a; } own;");
    assert!(of(plain, plain).is_ok());
    assert!(of(named, "uniform A { vec4 a; } other;").is_ok());
    assert!(of(named, plain).is_err());
    assert!(of(named, "uniform B { vec4 a; };").is_ok());
    assert!(of(plain, "uniform B { vec4 a; };").unwrap_err().contains("two blocks"));
}

#[test]
fn all_buffers_of_a_shader_count_together() {
    let of = |images: usize| {
        let list = |count: usize, one: &dyn Fn(usize) -> String| (0..count).map(one).collect::<String>();
        let names = list(16, &|i| format!("uniform U{i} {{ int u{i}; }};\n"))
            + &list(8, &|i| format!("layout(binding = {i}) buffer S{i} {{ int s{i}; }};\n"))
            + &list(images, &|i| format!("layout(r32i, binding = {i}) uniform highp iimage2D i{i};\n"));
        let sum = list(16, &|i| format!(" + u{i}")) + &list(8, &|i| format!(" + s{i}"));
        let sum = sum + &list(images, &|i| format!(" + imageAtomicAdd(i{i}, ivec2(0), 1)"));
        let compute = format!(
            "#version 320 es\nlayout(local_size_x = 1) in; layout(binding = 0) uniform atomic_uint hits;\n\
             {names}void main() {{ s0 = int(atomicCounter(hits)){sum}; }}"
        );
        link(vec![Arc::new(compile(&compute, Stage::Compute, 320).unwrap())], &Wishes::default())
    };
    assert_eq!(of(2).unwrap().storage.len(), 10);
    let text = of(3).map(|_| ()).unwrap_err();
    assert_eq!(text, "the compute shader needs 28 buffers, and 27 are possible");
}
