//! Scenes of version 3.2 with known pictures: shaders between the vertices and the pixels.

mod common;

use common::words::*;
use common::{App, BLACK, GREEN, RED as R, everywhere};

const GEOMETRY_SHADER: u32 = 0x8dd9;
const TESS_EVALUATION_SHADER: u32 = 0x8e87;
const TESS_CONTROL_SHADER: u32 = 0x8e88;
const PATCHES: u32 = 0xe;
const LINES_ADJACENCY: u32 = 0xa;
const PATCH_VERTICES: u32 = 0x8e72;
const HEAD: &str = "#version 320 es\nprecision highp float;\n";

fn program(app: &mut App, shaders: &[(u32, &str)]) -> u32 {
    let program = gl!(app, glCreateProgram()) as u32;
    for (kind, text) in shaders {
        let shader = app.shader(*kind, &format!("{HEAD}{text}"));
        gl!(app, glAttachShader(program, shader));
    }
    app.link(program);
    program
}

#[test]
fn a_geometry_shader_makes_squares_from_points() {
    everywhere(32, |app| {
        let vertex = "in vec3 at; out Data { vec2 color; flat int number; } data;\n\
            void main() { data.color = vec2(at.z, 1.0 - at.z); data.number = gl_VertexID; gl_Position = vec4(at.xy, 0, 1); }";
        // Two runs for each point: the second one makes a small triangle at the left border.
        let geometry = "layout(points, invocations = 2) in; layout(triangle_strip, max_vertices = 7) out;\n\
            in Data { vec2 color; flat int number; } data[]; out vec4 color; uniform float size;\n\
            void corner(float x, float y) { color = vec4(data[0].color, float(data[0].number == gl_PrimitiveIDIn), 1);\n\
              gl_Position = gl_in[0].gl_Position + vec4(x, y, 0, 0); EmitVertex(); }\n\
            void main() {\n\
              if (gl_InvocationID == 0) { corner(-size, -size); corner(size, -size); corner(-size, size); corner(size, size); }\n\
              else { gl_Position = vec4(-1, -1, 0, 1); color = vec4(1); EmitVertex(); EndPrimitive();\n\
                for (int i = 0; i < 3; i++) { gl_Position = vec4(-1.0 + float(i & 1) * 0.25, -1.0 + float(i >> 1) * 0.25, 0, 1);\n\
                  color = vec4(1, 1, 1, 1); EmitVertex(); } }\n\
            }";
        let fragment = "in vec4 color; out vec4 result; void main() { result = color; }";
        let p = program(
            app,
            &[(VERTEX_SHADER, vertex), (GEOMETRY_SHADER, geometry), (FRAGMENT_SHADER, fragment)],
        );
        let (at, size) = (app.attribute(p, "at"), app.uniform(p, "size"));
        gl!(app, glUniform1f(size, 0.25f32));
        app.floats(at, 3, &[-0.5, 0.5, 1.0, 0.5, 0.5, 0.0]);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(POINTS, 0, 2));
        app.check();
        app.expect(16, 36, [255, 0, 255, 255]);
        app.expect(48, 36, [0, 255, 255, 255]);
        app.expect(10, 31, [255, 0, 255, 255]);
        app.expect(6, 36, BLACK);
        app.expect(16, 28, BLACK);
        app.expect(1, 1, common::WHITE);
        app.expect(8, 6, BLACK);
    });
}

#[test]
fn a_geometry_shader_sees_neighbours() {
    everywhere(32, |app| {
        let vertex = "in vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        // The line goes between the neighbours.
        let geometry = "layout(lines_adjacency) in; layout(line_strip, max_vertices = 2) out;\n\
            void main() { gl_Position = gl_in[0].gl_Position; EmitVertex(); gl_Position = gl_in[3].gl_Position; EmitVertex(); }";
        let fragment = "out vec4 result; void main() { result = vec4(0, 1, 0, 1); }";
        let list = [-1.0f32, 0.02, 0.0, 0.9, 0.0, 0.9, 1.0, 0.02];
        for with in [true, false] {
            let mut all = vec![(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)];
            if with {
                all.push((GEOMETRY_SHADER, geometry));
            }
            let p = program(app, &all);
            let at = app.attribute(p, "at");
            app.floats(at, 2, &list);
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glDrawArrays(LINES_ADJACENCY, 0, 4));
            app.check();
            app.expect(20, 24, if with { GREEN } else { BLACK });
        }
    });
}

#[test]
fn a_patch_becomes_a_surface() {
    everywhere(32, |app| {
        let vertex = "in vec2 at; out vec2 place; void main() { place = at; gl_Position = vec4(at, 0, 1); }";
        // The corners wait for each other, and the third one gives what the others have made.
        let control = "layout(vertices = 4) out; in vec2 place[]; out vec2 moved[]; patch out vec4 color; uniform float level;\n\
            void main() {\n\
              moved[gl_InvocationID] = place[gl_InvocationID] * 0.5; gl_out[gl_InvocationID].gl_Position = gl_in[gl_InvocationID].gl_Position;\n\
              barrier();\n\
              if (gl_InvocationID == 2) { color = vec4(moved[1].x * 2.0, moved[0].x + 0.5, 0, float(gl_PatchVerticesIn) / 4.0); }\n\
              for (int i = 0; i < 4; i++) gl_TessLevelOuter[i] = level;\n\
              gl_TessLevelInner[0] = level; gl_TessLevelInner[1] = level + 1.0;\n\
            }";
        let evaluation = "layout(quads, fractional_odd_spacing, ccw) in; in vec2 moved[]; patch in vec4 color; out vec4 mixed;\n\
            void main() {\n\
              vec2 low = mix(moved[0], moved[1], gl_TessCoord.x), high = mix(moved[2], moved[3], gl_TessCoord.x);\n\
              gl_Position = vec4(mix(low, high, gl_TessCoord.y), 0, gl_in[0].gl_Position.w); mixed = color * vec4(1, 1, 1, 1) + vec4(0, 0, gl_TessCoord.x, 0);\n\
            }";
        let fragment = "in vec4 mixed; out vec4 result; void main() { result = mixed; }";
        let p = program(
            app,
            &[
                (VERTEX_SHADER, vertex),
                (TESS_CONTROL_SHADER, control),
                (TESS_EVALUATION_SHADER, evaluation),
                (FRAGMENT_SHADER, fragment),
            ],
        );
        let (at, level) = (app.attribute(p, "at"), app.uniform(p, "level"));
        app.floats(at, 2, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0]);
        gl!(app, glPatchParameteri(PATCH_VERTICES, 4));
        gl!(app, glEnable(CULL_FACE));
        for size in [1.0f32, 3.4, 8.0] {
            gl!(app, glUniform1f(level, size));
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glDrawArrays(PATCHES, 0, 4));
            app.check();
            app.expect(17, 13, [255, 0, 12, 255]);
            app.expect(46, 34, [255, 0, 243, 255]);
            app.expect(32, 24, [255, 0, 131, 255]);
            for (x, y) in [(15, 24), (48, 24), (32, 11), (32, 36)] {
                app.expect(x, y, BLACK);
            }
        }
        // Without a level nothing is left.
        gl!(app, glUniform1f(level, 0.0f32));
        app.clear([1.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(PATCHES, 0, 4));
        app.expect(32, 24, R);
    });
}

#[test]
fn colors_mix_with_equations_of_their_own() {
    const MULTIPLY: u32 = 0x9294;
    const SCREEN: u32 = 0x9295;
    const OVERLAY: u32 = 0x9296;
    const DIFFERENCE: u32 = 0x929e;
    const HSL_LUMINOSITY: u32 = 0x92b0;
    const INVALID_ENUM: u32 = 0x500;
    const INVALID_OPERATION: u32 = 0x502;
    everywhere(32, |app| {
        let vertex = "in vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        let fragment = "layout(blend_support_all_equations) out; out vec4 result; uniform vec4 color;\n\
            void main() { result = color; }";
        let p = program(app, &[(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)]);
        let (at, color) = (app.attribute(p, "at"), app.uniform(p, "color"));
        // Two triangles that leave the right half as it is.
        app.floats(at, 2, &[-1.0, -1.0, 0.0, -1.0, -1.0, 1.0, 0.0, 1.0]);
        gl!(app, glEnable(BLEND));
        let below = [0.8, 0.4, 0.2, 1.0];
        let scenes = [
            (MULTIPLY, 1.0, [51, 51, 51]),
            (MULTIPLY, 0.5, [128, 77, 51]),
            (SCREEN, 1.0, [217, 179, 255]),
            (OVERLAY, 1.0, [179, 102, 102]),
            (DIFFERENCE, 1.0, [140, 26, 204]),
            (HSL_LUMINOSITY, 1.0, [199, 97, 46]),
        ];
        for (equation, alpha, [r, g, b]) in scenes {
            app.clear(below);
            gl!(app, glUniform4f(color, 0.25f32 * alpha, 0.5f32 * alpha, alpha, alpha));
            gl!(app, glBlendEquation(equation));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            app.check();
            app.expect(10, 10, [r, g, b, 255]);
            app.expect(40, 10, [204, 102, 51, 255]);
        }
        gl!(app, glBlendEquationSeparate(MULTIPLY, MULTIPLY));
        assert_eq!(app.context.take_error(), INVALID_ENUM);
        // The shader must say that it knows the equation.
        let other = "layout(blend_support_screen) out; out vec4 result; void main() { result = vec4(1); }";
        program(app, &[(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, other)]);
        gl!(app, glBlendEquation(MULTIPLY));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        assert_eq!(app.context.take_error(), INVALID_OPERATION);
    });
}

#[test]
fn messages_and_names_are_kept() {
    const DEBUG_OUTPUT: u32 = 0x92e0;
    const MESSAGES: u32 = 0x9145;
    const DEPTH: u32 = 0x826d;
    const APPLICATION: u32 = 0x824a;
    const PUSH_GROUP: u32 = 0x8269;
    const NOTIFICATION: u32 = 0x826b;
    const TEXTURE: u32 = 0x1702;
    const DONT_CARE: u32 = 0x1100;
    let device = bareapk_gl::soft::open(bareapk_gl::soft::Settings {
        threads: Some(1),
        compile: bareapk_gl::soft::Compile::WhenWorth,
    });
    let mut app = App::new(std::sync::Arc::new(device), 32, 8, 8);
    let number = |app: &mut App, what: u32| {
        let mut out = [0i32];
        gl!(app, glGetIntegerv(what, &mut out));
        out[0]
    };
    // Without the switch nothing is written.
    gl!(app, glEnable(0));
    assert_eq!((app.context.take_error(), number(&mut app, MESSAGES)), (0x500, 0));
    gl!(app, glEnable(DEBUG_OUTPUT));
    gl!(app, glEnable(0));
    gl!(app, glPushDebugGroup(APPLICATION, 7, -1, c"part"));
    assert_eq!(
        (app.context.take_error(), number(&mut app, MESSAGES), number(&mut app, DEPTH)),
        (0x500, 2, 2)
    );
    let (mut kinds, mut ids, mut lengths, mut text) = ([0u32; 4], [0u32; 4], [0i32; 4], [0u8; 64]);
    let count = gl!(app, glGetDebugMessageLog(4, 64, 0, &mut kinds, &mut ids, 0, &mut lengths, &mut text));
    assert_eq!((count, kinds[0], kinds[1], ids[1]), (2, 0x824c, PUSH_GROUP, 7));
    assert_eq!(&text[..lengths.iter().sum::<i32>() as usize], b"glEnable: GL_INVALID_ENUM\0part\0");
    // What a group switches off comes back at its end.
    gl!(app, glDebugMessageControl(DONT_CARE, DONT_CARE, DONT_CARE, 0, 0, false));
    gl!(app, glEnable(0));
    assert_eq!((app.context.take_error(), number(&mut app, MESSAGES)), (0x500, 0));
    gl!(app, glPopDebugGroup());
    app.check();
    assert_eq!((number(&mut app, MESSAGES), number(&mut app, DEPTH)), (1, 1));
    gl!(app, glPopDebugGroup());
    assert_eq!(app.context.take_error(), 0x504);
    gl!(app, glDebugMessageCallback(0x1234u64, 5));
    gl!(app, glDebugMessageInsert(APPLICATION, 0x824c, 9, NOTIFICATION, 2, c"okay"));
    let (function, messages) = app.context.take_messages().expect("a message");
    assert_eq!((function, messages[0].id, &*messages[0].text), ((0x1234, 5), 9, "ok"));
    let texture = app.object("glGenTextures");
    gl!(app, glObjectLabel(TEXTURE, texture, -1, c"wall"));
    assert_eq!(app.context.take_error(), 0x501, "the number has no texture yet");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    gl!(app, glObjectLabel(TEXTURE, texture, -1, c"wall"));
    let mut name = [1u8; 3];
    gl!(app, glGetObjectLabel(TEXTURE, texture, 3, 0, &mut name));
    app.check();
    assert_eq!(&name, b"wa\0");
}

#[test]
fn a_geometry_shader_chooses_the_side_of_a_cube() {
    everywhere(32, |app| {
        let vertex = "void main() { gl_Position = vec4(0, 0, 0, 1); }";
        // A triangle over all of the third and of the fifth side.
        let geometry = "layout(points) in; layout(triangle_strip, max_vertices = 6) out; flat out int side;\n\
            void main() { for (int i = 0; i < 2; i++) { for (int c = 0; c < 3; c++) {\n\
              gl_Layer = i * 2 + 2; side = i; gl_Position = vec4(vec2(c & 1, c >> 1) * 4.0 - 1.0, 0, 1); EmitVertex(); }\n\
              EndPrimitive(); } }";
        let fragment = "flat in int side; out vec4 result;\n\
            void main() { result = vec4(side, float(gl_Layer) / 5.0, 0, 1); }";
        let p = program(
            app,
            &[(VERTEX_SHADER, vertex), (GEOMETRY_SHADER, geometry), (FRAGMENT_SHADER, fragment)],
        );
        gl!(app, glUseProgram(p));
        let cube = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_CUBE_MAP, cube));
        gl!(app, glTexStorage2D(TEXTURE_CUBE_MAP, 1, RGBA8, 8, 8));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture(FRAMEBUFFER, COLOR_ATTACHMENT0, cube, 0));
        gl!(app, glViewport(0, 0, 8, 8));
        app.clear([0.0, 0.0, 1.0, 1.0]);
        gl!(app, glDrawArrays(POINTS, 0, 1));
        app.check();
        let wanted =
            [common::BLUE, common::BLUE, [0, 102, 0, 255], common::BLUE, [255, 204, 0, 255], common::BLUE];
        for (side, color) in (0u32..).zip(wanted) {
            let target = TEXTURE_CUBE_MAP_POSITIVE_X + side;
            gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, target, cube, 0));
            app.expect(4, 4, color);
        }
    });
}

#[test]
fn images_count() {
    const R32I: u32 = 0x8235;
    const READ_WRITE: u32 = 0x88ba;
    const RED_INTEGER: u32 = 0x8d94;
    everywhere(32, |app| {
        // Each invocation adds one to a texel that four of them share, and writes the order in which they came.
        let text = "#version 320 es\nlayout(local_size_x = 8, local_size_y = 4) in;\n\
            layout(r32i, binding = 1) uniform highp iimage2D sums; layout(r32i, binding = 2) uniform highp iimage2D low;\n\
            layout(std430, binding = 0) buffer B { int seen[32]; };\n\
            void main() { ivec2 at = ivec2(gl_LocalInvocationID.xy);\n\
              seen[at.y * 8 + at.x] = imageAtomicAdd(sums, at / 2, 1) + imageSize(sums).x * 100;\n\
              imageAtomicMin(low, ivec2(0, 1), -at.x); }";
        let program = gl!(app, glCreateProgram()) as u32;
        let shader = app.shader(COMPUTE_SHADER, text);
        gl!(app, glAttachShader(program, shader));
        app.link(program);
        let textures = [app.object("glGenTextures"), app.object("glGenTextures")];
        for (unit, texture) in (1u32..).zip(textures) {
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexStorage2D(TEXTURE_2D, 1, R32I, 5, 3));
            gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 0, 0, 5, 3, RED_INTEGER, INT, &[10i32; 15]));
            gl!(app, glBindImageTexture(unit, texture, 0, false, 0, READ_WRITE, R32I));
        }
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBufferBase(SHADER_STORAGE_BUFFER, 0, buffer));
        gl!(app, glBufferData(SHADER_STORAGE_BUFFER, 128, 0, DYNAMIC_DRAW));
        gl!(app, glDispatchCompute(1, 1, 1));
        app.check();
        let at = gl!(app, glMapBufferRange(SHADER_STORAGE_BUFFER, 0, 128, MAP_READ_BIT));
        // SAFETY: the buffer has 32 numbers, and it stays mapped until they are read.
        let seen = unsafe { std::slice::from_raw_parts(at as usize as *const i32, 32) }.to_vec();
        gl!(app, glUnmapBuffer(SHADER_STORAGE_BUFFER));
        for group in 0..8 {
            let (x, y) = (group % 4 * 2, group / 4 * 2);
            let mut own = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| seen[(y + j) * 8 + x + i]);
            own.sort_unstable();
            assert_eq!(own, [510, 511, 512, 513], "{}: group {group}", app.name);
        }
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        for (texture, wanted) in textures.into_iter().zip([[14, 14, 14, 14, 10], [-7, 10, 10, 10, 10]]) {
            gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
            let mut row = [0i32; 20];
            gl!(app, glReadPixels(0, 1, 5, 1, RGBA_INTEGER, INT, &mut row));
            app.check();
            let red: Vec<i32> = row.iter().step_by(4).copied().collect();
            assert_eq!(red, wanted, "{}", app.name);
        }
    });
}

#[test]
fn an_image_has_another_format_than_its_texture() {
    const RGBA8: u32 = 0x8058;
    const READ_WRITE: u32 = 0x88ba;
    const R32UI: u32 = 0x8236;
    everywhere(32, |app| {
        // The numbers of the bytes change their places, which no color of four parts can do.
        let text = "#version 320 es\nlayout(local_size_x = 3, local_size_y = 2) in;\n\
            layout(r32ui, binding = 0) uniform highp uimage2D texels;\n\
            void main() { ivec2 at = ivec2(gl_LocalInvocationID.xy);\n\
              uint old = imageLoad(texels, at).x;\n\
              imageStore(texels, at, uvec4(old >> 8 | old << 24)); }";
        let program = gl!(app, glCreateProgram()) as u32;
        let shader = app.shader(COMPUTE_SHADER, text);
        gl!(app, glAttachShader(program, shader));
        app.link(program);
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexStorage2D(TEXTURE_2D, 1, RGBA8, 3, 2));
        let before: Vec<u8> = (1..=24).collect();
        gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 0, 0, 3, 2, RGBA, UNSIGNED_BYTE, &before[..]));
        gl!(app, glBindImageTexture(0, texture, 0, false, 0, READ_WRITE, R32UI));
        gl!(app, glDispatchCompute(1, 1, 1));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        let mut after = [0u8; 24];
        gl!(app, glReadPixels(0, 0, 3, 2, RGBA, UNSIGNED_BYTE, &mut after));
        app.check();
        let wanted: Vec<u8> =
            before.as_chunks::<4>().0.iter().flat_map(|c| [c[1], c[2], c[3], c[0]]).collect();
        assert_eq!(after[..], wanted, "{}", app.name);
    });
}

#[test]
fn blocks_come_from_plain_texels() {
    const RGBA16UI: u32 = 0x8d76;
    const COMPRESSED_RGB8_ETC2: u32 = 0x9274;
    everywhere(32, |app| {
        let [plain, blocks] = [app.object("glGenTextures"), app.object("glGenTextures")];
        gl!(app, glBindTexture(TEXTURE_2D, plain));
        gl!(app, glTexStorage2D(TEXTURE_2D, 1, RGBA16UI, 2, 1));
        // Two blocks of one color each: red, green and blue have four bits for both halves, and all texels get 2 more.
        let texels = [[0x4488u16, 0x0022, 0, 0], [0x00ff, 0x0011, 0, 0]].concat();
        gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 0, 0, 2, 1, RGBA_INTEGER, UNSIGNED_SHORT, &texels[..]));
        gl!(app, glBindTexture(TEXTURE_2D, blocks));
        gl!(app, glTexStorage2D(TEXTURE_2D, 1, COMPRESSED_RGB8_ETC2, 8, 4));
        for name in [TEXTURE_MIN_FILTER, TEXTURE_MAG_FILTER] {
            gl!(app, glTexParameteri(TEXTURE_2D, name, NEAREST));
        }
        gl!(app, glCopyImageSubData(plain, TEXTURE_2D, 0, 0, 0, 0, blocks, TEXTURE_2D, 0, 0, 0, 0, 2, 1, 1));
        app.check();
        let vertex =
            "in vec2 at; out vec2 uv; void main() { uv = at * 0.5 + 0.5; gl_Position = vec4(at, 0, 1); }";
        let fragment =
            "in vec2 uv; out vec4 result; uniform sampler2D map; void main() { result = texture(map, uv); }";
        let p = program(app, &[(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)]);
        let at = app.attribute(p, "at");
        app.floats(at, 2, &[-1.0, -1.0, 3.0, -1.0, -1.0, 3.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        app.check();
        app.expect(10, 20, [0x8a, 0x46, 0x24, 255]);
        app.expect(50, 20, [255, 2, 0x13, 255]);
    });
}

#[test]
fn a_geometry_shader_reads_a_texture() {
    everywhere(32, |app| {
        let vertex = "void main() { gl_Position = vec4(0, 0, 0, 1); }";
        let geometry = "layout(points) in; layout(triangle_strip, max_vertices = 3) out; flat out vec4 seen;\n\
            uniform sampler2D map;\n\
            void main() { for (int c = 0; c < 3; c++) { seen = textureLod(map, vec2(0.75, 0.25), 1.0);\n\
              gl_Position = vec4(vec2(c & 1, c >> 1) * 4.0 - 1.0, 0, 1); EmitVertex(); } }";
        let fragment = "flat in vec4 seen; out vec4 result; void main() { result = seen; }";
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexStorage2D(TEXTURE_2D, 3, RGBA8, 4, 4));
        let level = [common::RED, common::BLUE, common::WHITE, common::WHITE].concat();
        gl!(app, glTexSubImage2D(TEXTURE_2D, 1, 0, 0, 2, 2, RGBA, UNSIGNED_BYTE, &level[..]));
        program(app, &[(VERTEX_SHADER, vertex), (GEOMETRY_SHADER, geometry), (FRAGMENT_SHADER, fragment)]);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(POINTS, 0, 1));
        app.check();
        app.expect(20, 20, common::BLUE);
    });
}

#[test]
fn arrays_get_their_sizes_from_their_values() {
    everywhere(32, |app| {
        let vertex = "in vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        let fragment = "out vec4 result; uniform float one;\n\
            void main() { float[2][3] a; a = float[][](float[](0.0, one, 0.0), float[](0.0, 0.0, one));\n\
              float b[][3] = float[][3](float[3](one, one, one));\n\
              result = vec4(a[0][1], b[0][2] - a[1][2], float(b.length()), 1); }";
        let p = program(app, &[(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)]);
        let (at, one) = (app.attribute(p, "at"), app.uniform(p, "one"));
        gl!(app, glUniform1f(one, 1.0f32));
        app.floats(at, 2, &[-1.0, -1.0, 3.0, -1.0, -1.0, 3.0]);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        app.check();
        app.expect(20, 20, [255, 0, 255, 255]);
    });
}

#[test]
fn a_texture_has_a_border() {
    const CLAMP_TO_BORDER: u32 = 0x812d;
    const TEXTURE_BORDER_COLOR: u32 = 0x1004;
    const COMPARE_MODE: u32 = 0x884c;
    const COMPARE_FUNC: u32 = 0x884d;
    const COMPARE_REF_TO_TEXTURE: u32 = 0x884e;
    const DEPTH_COMPONENT32F: u32 = 0x8cac;
    everywhere(32, |app| {
        let vertex =
            "in vec2 at; out vec2 uv; void main() { uv = at * 1.5 + 0.5; gl_Position = vec4(at, 0, 1); }";
        let fragment =
            "in vec2 uv; out vec4 result; uniform sampler2D map; void main() { result = texture(map, uv); }";
        let p = program(app, &[(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)]);
        let at = app.attribute(p, "at");
        app.floats(at, 2, &[-1.0, -1.0, 3.0, -1.0, -1.0, 3.0]);
        // The picture has the third of the window in the middle. Its two texels are red and blue.
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        let texels = [common::RED, common::BLUE].concat();
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 2, 1, 0, RGBA, UNSIGNED_BYTE, &texels[..]));
        for way in [TEXTURE_WRAP_S, TEXTURE_WRAP_T] {
            gl!(app, glTexParameteri(TEXTURE_2D, way, CLAMP_TO_BORDER));
        }
        gl!(app, glTexParameterfv(TEXTURE_2D, TEXTURE_BORDER_COLOR, &[0.0f32, 0.4, 0.2, 1.0]));
        let green = [0, 102, 51, 255];
        for (filter, middle, edge) in
            [(NEAREST, [255, 0, 0, 255], common::RED), (LINEAR, [255, 0, 0, 255], [128, 51, 26, 255])]
        {
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, filter));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, filter));
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glDrawArrays(TRIANGLES, 0, 3));
            app.check();
            app.expect(5, 24, green);
            app.expect(60, 24, green);
            app.expect(32, 3, green);
            // The middle of the red texel, and its left edge.
            let (own, left) = (app.pixel(26, 24), app.pixel(21, 24));
            let near = |a: [u8; 4], b: [u8; 4], most: u8| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= most);
            assert!(near(own, middle, 12), "{}: {own:?}", app.name);
            assert!(near(left, edge, 24), "{}: {left:?}", app.name);
        }
        // A shadow with a level: the second level has another depth than the first one.
        let shadow = "in vec2 uv; out vec4 result; uniform highp sampler2DShadow map;\n\
            void main() { result = vec4(textureLod(map, vec3(0.5, 0.5, 0.5), 0.0), textureLod(map, vec3(0.5, 0.5, 0.5), 1.0), 0, 1); }";
        program(app, &[(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, shadow)]);
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexStorage2D(TEXTURE_2D, 2, DEPTH_COMPONENT32F, 2, 2));
        gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 0, 0, 2, 2, DEPTH_COMPONENT, FLOAT, &[0.25f32; 4]));
        gl!(app, glTexSubImage2D(TEXTURE_2D, 1, 0, 0, 1, 1, DEPTH_COMPONENT, FLOAT, &[0.75f32]));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST_MIPMAP_NEAREST));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST));
        gl!(app, glTexParameteri(TEXTURE_2D, COMPARE_MODE, COMPARE_REF_TO_TEXTURE));
        gl!(app, glTexParameteri(TEXTURE_2D, COMPARE_FUNC, LESS));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        app.check();
        app.expect(20, 20, GREEN);
    });
}
