//! Scenes of versions 3.0 and 3.1 with known pictures.

mod common;

use common::words::*;
use common::{App, BLACK, BLUE, GREEN, RED as R, WHITE, everywhere, on_devices};

const HEAD: &str = "#version 300 es\nprecision highp float; precision highp int;\n";
const SQUARE: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
/// A square over the window without any attribute.
const WHOLE: &str = "#version 300 es\nout vec2 uv; void main() { uv = vec2(gl_VertexID & 1, gl_VertexID >> 1);\n\
    gl_Position = vec4(uv * 2.0 - 1.0, 0, 1); }";

fn whole(app: &mut App, fragment: &str) -> u32 {
    let p = whole_again(app, fragment);
    app.clear([0.0, 0.0, 0.0, 1.0]);
    p
}

/// The same over what is there.
fn whole_again(app: &mut App, fragment: &str) -> u32 {
    app.program(WHOLE, &format!("{HEAD}in vec2 uv; out vec4 color;\n{fragment}"))
}

fn draw(app: &mut App) {
    gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
}

#[test]
fn uniform_blocks_come_from_buffers() {
    everywhere(30, |app| {
        let p = whole(
            app,
            "layout(std140) uniform A { mat2 m; vec3 v; float f; float list[2]; }; layout(std140) uniform B { vec4 c[2]; } b[2];\n\
             void main() { color = uv.y > 0.5 ? b[1].c[1] : vec4(m[1].x, v.y, f, list[1]); }",
        );
        for (name, binding) in [("A", 1), ("B[0]", 2), ("B[1]", 3)] {
            let name = std::ffi::CString::new(name).unwrap();
            let index = gl!(app, glGetUniformBlockIndex(p, name.as_c_str()));
            gl!(app, glUniformBlockBinding(p, index, binding));
        }
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(UNIFORM_BUFFER, buffer));
        // The first block has columns at 0 and 16, a vector at 32, a number at 44, and a list at 48.
        let mut bytes = vec![0f32; 128];
        (bytes[4], bytes[9], bytes[11], bytes[16]) = (1.0, 0.5, 0.25, 1.0);
        bytes[64 + 4..64 + 8].copy_from_slice(&[0.0, 0.0, 1.0, 1.0]);
        gl!(app, glBufferData(UNIFORM_BUFFER, 512, &bytes[..], DYNAMIC_DRAW));
        gl!(app, glBindBufferRange(UNIFORM_BUFFER, 1, buffer, 0, 256));
        gl!(app, glBindBufferRange(UNIFORM_BUFFER, 3, buffer, 256, 32));
        draw(app);
        app.expect(30, 10, [255, 128, 64, 255]);
        app.expect(30, 40, BLUE);
    });
}

#[test]
fn instances_and_whole_numbers() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nin vec2 at; in ivec2 step; in uint kind; flat out uint k;\n\
            void main() { k = kind; gl_Position = vec4((at * 0.5 + vec2(step) * 0.5 + vec2(gl_InstanceID % 2 * 0)), 0, 1); }";
        let fragment = format!(
            "{HEAD}flat in uint k; out vec4 color; void main() {{ color = vec4(k & 1u, k >> 1 & 1u, k >> 2, 1); }}"
        );
        let p = app.program(vertex, &fragment);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        let (at, step, kind) = (app.attribute(p, "at"), app.attribute(p, "step"), app.attribute(p, "kind"));
        app.floats(at, 2, &SQUARE);
        let steps = [-1i8, -1, 1, -1, -1, 1, 1, 1];
        gl!(app, glEnableVertexAttribArray(step));
        gl!(app, glVertexAttribIPointer(step, 2, BYTE, 2, &steps));
        gl!(app, glVertexAttribDivisor(step, 1));
        // A new number for every second instance.
        let kinds = [1u32, 4];
        gl!(app, glEnableVertexAttribArray(kind));
        gl!(app, glVertexAttribIPointer(kind, 1, UNSIGNED_INT, 0, &kinds));
        gl!(app, glVertexAttribDivisor(kind, 2));
        gl!(app, glDrawArraysInstanced(TRIANGLE_STRIP, 0, 4, 4));
        app.expect(10, 10, R);
        app.expect(50, 10, R);
        app.expect(10, 40, BLUE);
        app.expect(50, 40, BLUE);
    });
}

#[test]
fn several_colors_and_whole_formats() {
    everywhere(30, |app| {
        let p = app.program(
            WHOLE,
            &format!(
                "{HEAD}in vec2 uv; layout(location = 0) out vec4 a; layout(location = 1) out uvec4 b;\n\
                 void main() {{ a = vec4(uv.x > 0.5, 0, 0, 1); b = uvec4(gl_FragCoord.xy, 7u, 4000000000u); }}"
            ),
        );
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        for (i, format) in [RGBA8, RGBA32UI].into_iter().enumerate() {
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexStorage2D(TEXTURE_2D, 1, format, 8, 8));
            let place = COLOR_ATTACHMENT0 + i as u32;
            gl!(app, glFramebufferTexture2D(FRAMEBUFFER, place, TEXTURE_2D, texture, 0));
        }
        gl!(app, glDrawBuffers(2, &[COLOR_ATTACHMENT0, COLOR_ATTACHMENT0 + 1]));
        assert_eq!(gl!(app, glCheckFramebufferStatus(FRAMEBUFFER)) as u32, FRAMEBUFFER_COMPLETE);
        gl!(app, glUseProgram(p));
        gl!(app, glViewport(0, 0, 8, 8));
        gl!(app, glClearBufferuiv(0x1800, 1, &[1u32, 2, 3, 4]));
        gl!(app, glEnable(SCISSOR_TEST));
        gl!(app, glScissor(0, 0, 8, 4));
        draw(app);
        app.expect(1, 1, BLACK);
        app.expect(6, 1, R);
        gl!(app, glReadBuffer(COLOR_ATTACHMENT0 + 1));
        let mut out = [0u32; 8];
        gl!(app, glReadPixels(5, 3, 1, 1, RGBA_INTEGER, UNSIGNED_INT, &mut out[..4]));
        gl!(app, glReadPixels(5, 4, 1, 1, RGBA_INTEGER, UNSIGNED_INT, &mut out[4..]));
        assert_eq!(out, [5, 3, 7, 4_000_000_000, 1, 2, 3, 4], "{}", app.name);
    });
}

#[test]
fn textures_of_all_kinds() {
    everywhere(30, |app| {
        let p = whole(
            app,
            "precision highp sampler3D; precision highp sampler2DArray; precision highp usampler2D; precision highp sampler2DShadow;\n\
             uniform sampler3D deep; uniform sampler2DArray list; uniform usampler2D whole; uniform sampler2DShadow shadow; uniform sampler2D red;\n\
             void main() { if (uv.x < 0.25) color = texture(deep, vec3(uv, 0.75)); else if (uv.x < 0.5) color = texture(list, vec3(uv, 1.0));\n\
             else if (uv.x < 0.75) color = vec4(texture(whole, uv * 3.0)) / 255.0; else color = vec4(texture(shadow, vec3(uv, uv.y)), texelFetch(red, ivec2(1, 0), 0).rgb);\n\
             color.a = 1.0; }",
        );
        for (i, name) in ["deep", "list", "whole", "shadow", "red"].into_iter().enumerate() {
            let place = app.uniform(p, name);
            gl!(app, glUniform1i(place, i));
        }
        let set = |app: &mut App, unit: u32, target: u32| {
            gl!(app, glActiveTexture(TEXTURE0 + unit));
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(target, texture));
            gl!(app, glTexParameteri(target, TEXTURE_MIN_FILTER, NEAREST as i32));
            gl!(app, glTexParameteri(target, TEXTURE_MAG_FILTER, NEAREST as i32));
        };
        set(app, 0, TEXTURE_3D);
        let two = [R, GREEN].concat();
        gl!(app, glTexImage3D(TEXTURE_3D, 0, RGBA8, 1, 1, 2, 0, RGBA, UNSIGNED_BYTE, &two[..]));
        set(app, 1, TEXTURE_2D_ARRAY);
        let two = [R, BLUE].concat();
        gl!(app, glTexImage3D(TEXTURE_2D_ARRAY, 0, RGBA8, 1, 1, 2, 0, RGBA, UNSIGNED_BYTE, &two[..]));
        set(app, 2, TEXTURE_2D);
        // Whole numbers repeat, too: the third of three columns.
        gl!(
            app,
            glTexImage2D(TEXTURE_2D, 0, 0x8d7c, 1, 1, 0, RGBA_INTEGER, UNSIGNED_BYTE, &[9u8, 80, 70, 1])
        );
        set(app, 3, TEXTURE_2D);
        gl!(app, glTexParameteri(TEXTURE_2D, 0x884c, 0x884e));
        gl!(app, glTexImage2D(TEXTURE_2D, 0, 0x8cac, 1, 1, 0, DEPTH_COMPONENT, FLOAT, &[0.5f32]));
        set(app, 4, TEXTURE_2D);
        gl!(app, glTexImage2D(TEXTURE_2D, 0, 0x822e, 2, 1, 0, RED, FLOAT, &[0.0f32, 0.25]));
        app.check();
        draw(app);
        app.expect(8, 20, GREEN);
        app.expect(24, 20, BLUE);
        app.expect(40, 20, [9, 80, 70, 255]);
        // The place below 0.5 is nearer than the depth of the texture.
        app.expect(56, 10, [255, 64, 0, 255]);
        app.expect(56, 40, [0, 64, 0, 255]);
    });
}

#[test]
fn a_channel_stands_for_another_one() {
    // WebGL has no words for this.
    on_devices(30, |app| {
        whole(app, "uniform sampler2D red; void main() { color = texelFetch(red, ivec2(1, 0), 0); }");
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as i32));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as i32));
        gl!(app, glTexParameteri(TEXTURE_2D, 0x8e43, RED as i32));
        gl!(app, glTexImage2D(TEXTURE_2D, 0, 0x822e, 2, 1, 0, RED, FLOAT, &[0.0f32, 0.25]));
        draw(app);
        app.expect(20, 20, [64, 64, 0, 255]);
    });
}

#[test]
fn samples_are_put_together() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nin vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        let p = app.program(vertex, &format!("{HEAD}out vec4 color; void main() {{ color = vec4(1); }}"));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        let buffer = app.object("glGenRenderbuffers");
        gl!(app, glBindRenderbuffer(RENDERBUFFER, buffer));
        gl!(app, glRenderbufferStorageMultisample(RENDERBUFFER, 4, RGBA8, 64, 48));
        gl!(app, glFramebufferRenderbuffer(FRAMEBUFFER, COLOR_ATTACHMENT0, RENDERBUFFER, buffer));
        gl!(app, glClearColor(0.0f32, 0.0f32, 0.0f32, 1.0f32));
        gl!(app, glClear(COLOR_BUFFER_BIT));
        // The edge goes through the middle of a column of pixels.
        let edge = 0.5 / 32.0;
        let at = app.attribute(p, "at");
        let corners = [-1.0, -3.0, edge, -3.0, -1.0, 3.0, edge, 3.0];
        app.floats(at, 2, &corners);
        draw(app);
        gl!(app, glBindFramebuffer(DRAW_FRAMEBUFFER, 0));
        gl!(app, glBlitFramebuffer(0, 0, 64, 48, 0, 0, 64, 48, COLOR_BUFFER_BIT, NEAREST));
        gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
        app.expect(31, 20, WHITE);
        app.expect(33, 20, BLACK);
        let between = app.pixel(32, 20);
        assert!((100..160).contains(&between[0]), "{}: {between:?}", app.name);
    });
}

#[test]
fn a_blit_scales_and_turns() {
    everywhere(30, |app| {
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        let four = [R, GREEN, BLUE, WHITE].concat();
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA8, 2, 2, 0, RGBA, UNSIGNED_BYTE, &four[..]));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(READ_FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(READ_FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        // Turned over from left to right, in the left half of the window.
        gl!(app, glBlitFramebuffer(0, 0, 2, 2, 32, 0, 0, 48, COLOR_BUFFER_BIT, NEAREST));
        gl!(app, glBindFramebuffer(READ_FRAMEBUFFER, 0));
        app.expect(4, 4, GREEN);
        app.expect(28, 4, R);
        app.expect(4, 40, WHITE);
        app.expect(28, 40, BLUE);
        app.expect(40, 20, BLACK);
    });
}

/// As browsers do with a picture that a page has finished.
#[cfg(feature = "draw")]
#[test]
fn the_source_of_a_copy_is_given_up_alone() {
    everywhere(31, |app| {
        let mut frames = [0; 2];
        for frame in &mut frames {
            *frame = app.object("glGenFramebuffers");
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexStorage2D(TEXTURE_2D, 1, RGBA8, 64, 48));
            gl!(app, glBindFramebuffer(FRAMEBUFFER, *frame));
            gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        }
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frames[0]));
        app.clear([1.0, 0.0, 0.0, 1.0]);
        gl!(app, glBindFramebuffer(DRAW_FRAMEBUFFER, frames[1]));
        gl!(app, glBlitFramebuffer(0, 0, 64, 48, 0, 0, 64, 48, COLOR_BUFFER_BIT, NEAREST));
        gl!(app, glInvalidateFramebuffer(READ_FRAMEBUFFER, 1, &[COLOR_ATTACHMENT0]));
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frames[1]));
        // What is given up goes when nobody draws.
        app.context().device().rest();
        app.expect(20, 20, R);
        gl!(app, glInvalidateFramebuffer(FRAMEBUFFER, 1, &[COLOR_ATTACHMENT0]));
        app.clear([0.0, 1.0, 0.0, 1.0]);
        app.expect(20, 20, GREEN);
        gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
    });
}

#[test]
fn questions_about_visibility() {
    // A page has the answer only after the frame, and this app wants it before.
    on_devices(30, |app| {
        whole(app, "uniform float far; void main() { color = vec4(1); gl_FragDepth = far; }");
        gl!(app, glEnable(DEPTH_TEST));
        let query = app.object("glGenQueries");
        let ask = |app: &mut App, far: f32| {
            let mut program = [0i32];
            gl!(app, glGetIntegerv(0x8b8d, &mut program));
            let place = app.uniform(program[0] as u32, "far");
            gl!(app, glUniform1f(place, far));
            gl!(app, glBeginQuery(ANY_SAMPLES_PASSED, query));
            draw(app);
            gl!(app, glEndQuery(ANY_SAMPLES_PASSED));
            let mut result = [9u32];
            gl!(app, glGetQueryObjectuiv(query, QUERY_RESULT, &mut result));
            app.check();
            result[0]
        };
        assert_eq!((ask(app, 0.5), ask(app, 0.8), ask(app, 0.2)), (1, 0, 1), "{}", app.name);
    });
}

#[test]
fn a_loop_until_an_answer_is_there_ends() {
    everywhere(30, |app| {
        whole(app, "void main() { color = vec4(1); }");
        let query = app.object("glGenQueries");
        gl!(app, glBeginQuery(ANY_SAMPLES_PASSED, query));
        draw(app);
        gl!(app, glEndQuery(ANY_SAMPLES_PASSED));
        let mut answer = [0u32];
        while answer[0] == 0 {
            gl!(app, glGetQueryObjectuiv(query, QUERY_RESULT_AVAILABLE, &mut answer));
        }
        gl!(app, glGetQueryObjectuiv(query, QUERY_RESULT, &mut answer));
        assert_eq!(answer[0], 1);
    });
}

#[test]
fn buffers_are_copied_and_mapped() {
    everywhere(30, |app| {
        let (a, b) = (app.object("glGenBuffers"), app.object("glGenBuffers"));
        gl!(app, glBindBuffer(0x8f36, a));
        gl!(app, glBufferData(0x8f36, 8, &[1u8, 2, 3, 4, 5, 6, 7, 8], STATIC_DRAW));
        gl!(app, glBindBuffer(0x8f37, b));
        gl!(app, glBufferData(0x8f37, 8, 0, STATIC_DRAW));
        gl!(app, glCopyBufferSubData(0x8f36, 0x8f37, 2, 1, 4));
        let at = gl!(app, glMapBufferRange(0x8f37, 0, 8, MAP_READ_BIT));
        // SAFETY: the buffer has 8 bytes and stays mapped until the end of the test.
        let bytes = unsafe { std::slice::from_raw_parts(at as usize as *const u8, 8) };
        assert_eq!(bytes, [0, 3, 4, 5, 6, 0, 0, 0]);
        assert_eq!(gl!(app, glUnmapBuffer(0x8f37)), 1);
    });
}

#[test]
fn a_strip_starts_again() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nin vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        let p = app.program(vertex, &format!("{HEAD}out vec4 color; void main() {{ color = vec4(1); }}"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        let at = app.attribute(p, "at");
        // Two boxes at the left and the right side.
        let boxes = [-1.0, -1.0, -0.5, -1.0, -1.0, 1.0, -0.5, 1.0, 0.5, -1.0, 1.0, -1.0, 0.5, 1.0, 1.0, 1.0];
        app.floats(at, 2, &boxes);
        gl!(app, glEnable(PRIMITIVE_RESTART_FIXED_INDEX));
        for kind in [UNSIGNED_BYTE, UNSIGNED_SHORT] {
            app.clear([0.0, 0.0, 0.0, 1.0]);
            let bytes = [0u8, 1, 2, 3, 255, 4, 5, 6, 7];
            let shorts = [0u16, 1, 2, 3, 0xffff, 4, 5, 6, 7];
            if kind == UNSIGNED_BYTE {
                gl!(app, glDrawElements(TRIANGLE_STRIP, 9, kind, &bytes));
            } else {
                gl!(app, glDrawElements(TRIANGLE_STRIP, 9, kind, &shorts));
            }
            app.expect(5, 20, WHITE);
            app.expect(60, 20, WHITE);
            app.expect(32, 20, BLACK);
        }
    });
}

#[test]
fn a_compute_shader_fills_a_buffer() {
    everywhere(31, |app| {
        let program = gl!(app, glCreateProgram()) as u32;
        let text = "#version 310 es\nlayout(local_size_x = 4) in; layout(std430, binding = 1) buffer B { uint sum; int low; uint list[]; };\n\
            uniform uint add; shared uint all; void main() { uint i = gl_GlobalInvocationID.x; list[i] = i * i + add;\n\
            atomicAdd(sum, i); atomicMin(low, -int(i)); }";
        let shader = app.shader(COMPUTE_SHADER, text);
        gl!(app, glAttachShader(program, shader));
        app.link(program);
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(SHADER_STORAGE_BUFFER, buffer));
        gl!(app, glBufferData(SHADER_STORAGE_BUFFER, 40, &[0u32; 10], DYNAMIC_DRAW));
        gl!(app, glBindBufferBase(SHADER_STORAGE_BUFFER, 1, buffer));
        let add = app.uniform(program, "add");
        gl!(app, glUniform1ui(add, 100));
        gl!(app, glDispatchCompute(2, 1, 1));
        let at = gl!(app, glMapBufferRange(SHADER_STORAGE_BUFFER, 0, 40, MAP_READ_BIT));
        // SAFETY: the buffer has 40 bytes and stays mapped until the end of the test.
        let words = unsafe { std::slice::from_raw_parts(at as usize as *const u32, 10) };
        let wanted = [28, -7i32 as u32, 100, 101, 104, 109, 116, 125, 136, 149];
        assert_eq!(words, wanted, "{}", app.name);
    });
}

#[test]
fn outputs_of_vertices_go_to_a_buffer() {
    const FEEDBACK: u32 = 0x8c8e;
    const DISCARD: u32 = 0x8c89;
    // WebGL tells the answer of a query only after the frame.
    on_devices(30, |app| {
        let program = gl!(app, glCreateProgram()) as u32;
        let vertex = "#version 300 es\nin vec2 at; out vec3 twice; flat out int number; void main() {\n\
            twice = vec3(at * 2.0, gl_VertexID); number = gl_VertexID * 10 + gl_InstanceID; gl_Position = vec4(at, 0, 1); }";
        let fragment = format!("{HEAD}out vec4 color; void main() {{ color = vec4(1); }}");
        for (kind, text) in [(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, &fragment)] {
            let shader = app.shader(kind, text);
            gl!(app, glAttachShader(program, shader));
        }
        // All outputs in one buffer, one after the other.
        let names = [c"number".as_ptr() as u64, c"twice".as_ptr() as u64];
        gl!(app, glTransformFeedbackVaryings(program, 2, &names, 0x8c8c));
        app.link(program);
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBufferBase(FEEDBACK, 0, buffer));
        gl!(app, glBufferData(FEEDBACK, 128, 0, STATIC_DRAW));
        let at = app.attribute(program, "at");
        let places = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        app.floats(at, 2, &places);
        let query = app.object("glGenQueries");
        gl!(app, glEnable(DISCARD));
        gl!(app, glBeginQuery(0x8c88, query));
        gl!(app, glBeginTransformFeedback(POINTS));
        gl!(app, glDrawArrays(POINTS, 1, 2));
        gl!(app, glDrawArraysInstanced(POINTS, 0, 1, 2));
        gl!(app, glEndTransformFeedback());
        gl!(app, glEndQuery(0x8c88));
        let mut written = [0u32];
        gl!(app, glGetQueryObjectuiv(query, QUERY_RESULT, &mut written));
        assert_eq!(written, [4]);
        let at = gl!(app, glMapBufferRange(FEEDBACK, 0, 64, MAP_READ_BIT));
        // SAFETY: the buffer has 128 bytes and stays mapped until the end of the test.
        let words = unsafe { std::slice::from_raw_parts(at as usize as *const u32, 16) };
        let one = |i: usize| (words[i * 4], [1, 2, 3].map(|c| f32::from_bits(words[i * 4 + c])));
        assert_eq!((one(0), one(1)), ((10, [6.0, 8.0, 1.0]), (20, [10.0, 12.0, 2.0])), "{}", app.name);
        assert_eq!((one(2), one(3)), ((0, [2.0, 4.0, 0.0]), (1, [2.0, 4.0, 0.0])), "{}", app.name);
    });
}

#[test]
fn a_compute_shader_writes_a_picture() {
    everywhere(31, |app| {
        let program = gl!(app, glCreateProgram()) as u32;
        let text = "#version 310 es\nlayout(local_size_x = 4, local_size_y = 4) in;\n\
            layout(rgba8, binding = 2) writeonly uniform highp image2D picture;\n\
            void main() { ivec2 p = ivec2(gl_GlobalInvocationID.xy);\n\
            imageStore(picture, p, vec4(p.x < 4 ? 1.0 : 0.0, float(p.y) / 7.0, 0.0, 1.0)); }";
        let shader = app.shader(COMPUTE_SHADER, text);
        gl!(app, glAttachShader(program, shader));
        app.link(program);
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexStorage2D(TEXTURE_2D, 1, RGBA8, 8, 8));
        gl!(app, glBindImageTexture(2, texture, 0, false, 0, 0x88b9, RGBA8));
        gl!(app, glDispatchCompute(2, 2, 1));
        gl!(app, glMemoryBarrier(u32::MAX));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        app.expect(0, 0, R);
        app.expect(3, 7, [255, 255, 0, 255]);
        app.expect(4, 7, GREEN);
        app.expect(7, 0, BLACK);
    });
}

#[test]
fn an_image_has_the_format_of_its_texture() {
    everywhere(31, |app| {
        let run = |app: &mut App, body: &str| {
            let program = gl!(app, glCreateProgram()) as u32;
            let text = format!("#version 310 es\nlayout(local_size_x = 8, local_size_y = 8) in;\n{body} }}");
            let shader = app.shader(COMPUTE_SHADER, &text);
            gl!(app, glAttachShader(program, shader));
            app.link(program);
            gl!(app, glUseProgram(program));
            gl!(app, glDispatchCompute(1, 1, 1));
            gl!(app, glMemoryBarrier(u32::MAX));
        };
        let picture = |app: &mut App, unit: u32, format: u32| {
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexStorage2D(TEXTURE_2D, 1, format, 8, 8));
            gl!(app, glBindImageTexture(unit, texture, 0, false, 0, 0x88ba, format));
            texture
        };
        // Engines write one format into all their shaders, and bind pictures with others.
        picture(app, 0, 0x881a);
        let last = picture(app, 1, RGBA8);
        run(
            app,
            "layout(rgba32f, binding = 0) writeonly uniform highp image2D to; void main() {\n\
            ivec2 p = ivec2(gl_GlobalInvocationID.xy); imageStore(to, p, vec4(p.x < 4 ? 2.0 : 0.5, 0.25, 0.0, 1.0));",
        );
        run(
            app,
            "layout(rgba32f, binding = 0) readonly uniform highp image2D from;\n\
            layout(rgba32f, binding = 1) writeonly uniform highp image2D to; void main() {\n\
            ivec2 p = ivec2(gl_GlobalInvocationID.xy); imageStore(to, p, imageLoad(from, p) * 0.5);",
        );
        app.check();
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, last, 0));
        app.expect(1, 1, [255, 32, 0, 128]);
        app.expect(6, 6, [64, 32, 0, 128]);
    });
}

#[test]
fn a_shader_reads_the_depth_that_it_tests() {
    everywhere(30, |app| {
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        let mut pictures = [0; 2];
        for (i, format) in [RGBA8, 0x8cac].into_iter().enumerate() {
            pictures[i] = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, pictures[i]));
            gl!(app, glTexStorage2D(TEXTURE_2D, 1, format, 32, 32));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as i32));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as i32));
            let place = [COLOR_ATTACHMENT0, DEPTH_ATTACHMENT][i];
            gl!(app, glFramebufferTexture2D(FRAMEBUFFER, place, TEXTURE_2D, pictures[i], 0));
        }
        gl!(app, glViewport(0, 0, 32, 32));
        gl!(app, glEnable(DEPTH_TEST));
        // The left half gets a depth of 0.25, and the right half stays at 1.
        let half = "#version 300 es\nvoid main() { vec2 p = vec2(gl_VertexID & 1, gl_VertexID >> 1);\n\
            gl_Position = vec4(p.x - 1.0, p.y * 2.0 - 1.0, -0.5, 1); }";
        app.program(half, &format!("{HEAD}out vec4 color; void main() {{ color = vec4(0, 1, 0, 1); }}"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        draw(app);
        // The next one is at 0.5. Below, each pixel shows the depth that is there. Above, the test hides the left half.
        gl!(app, glDepthMask(false));
        gl!(app, glDepthFunc(0x0207));
        whole_again(
            app,
            "uniform sampler2D deep; void main() { color = vec4(texture(deep, uv).r, 0, 0, 1); }",
        );
        gl!(app, glEnable(0x0c11));
        gl!(app, glScissor(0, 0, 32, 16));
        draw(app);
        gl!(app, glDepthFunc(0x0201));
        gl!(app, glScissor(0, 16, 32, 16));
        draw(app);
        app.check();
        app.expect(8, 8, [64, 0, 0, 255]);
        app.expect(24, 8, [255, 0, 0, 255]);
        app.expect(8, 24, GREEN);
        app.expect(24, 24, [255, 0, 0, 255]);
    });
}

#[test]
fn a_draw_reads_its_own_target() {
    everywhere(30, |app| {
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(
            app,
            glTexImage2D(
                TEXTURE_2D,
                0,
                RGBA,
                4,
                4,
                0,
                RGBA,
                UNSIGNED_BYTE,
                &[255u8, 100, 0, 255].repeat(16)[..]
            )
        );
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as i32));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as i32));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        gl!(app, glViewport(0, 0, 4, 4));
        // Each pixel reads only its own place, so the order of the pixels does not matter.
        whole_again(app, "uniform sampler2D own; void main() { color = texture(own, uv).grba; }");
        draw(app);
        app.expect(1, 2, [100, 255, 0, 255]);
        draw(app);
        app.expect(1, 2, [255, 100, 0, 255]);
        app.check();
    });
}

#[test]
fn a_vertex_shader_reads_a_storage_block() {
    everywhere(31, |app| {
        let mut most = [0i32];
        gl!(app, glGetIntegerv(0x90d6, &mut most));
        assert!(most[0] >= 4, "{}: {most:?}", app.name);
        let vertex = "#version 310 es\nstruct Corner { vec2 at; uint color; };\n\
            layout(std430, binding = 3) readonly buffer Corners { float scale; Corner list[]; };\n\
            flat out highp uint color; void main() { Corner c = list[gl_VertexID];\n\
            color = c.color; gl_Position = vec4(c.at * scale, 0, 1); }";
        let fragment = "#version 310 es\nprecision highp float; flat in highp uint color; out vec4 result;\n\
            layout(std430, binding = 5) readonly buffer Colors { vec4 colors[]; };\n\
            void main() { result = colors[color]; }";
        app.program(vertex, fragment);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        // The list begins after 8 bytes, and a corner has 16 with the space behind its number.
        let corner = |x: f32, y: f32, color: u32| [x.to_bits(), y.to_bits(), color, 0];
        let mut corners = vec![0.5f32.to_bits(), 0];
        for (x, y) in [(-2.0, -2.0), (0.0, -2.0), (-2.0, 2.0), (0.0, 2.0)] {
            corners.extend(corner(x, y, 1));
        }
        let buffers = [app.object("glGenBuffers"), app.object("glGenBuffers")];
        gl!(app, glBindBuffer(SHADER_STORAGE_BUFFER, buffers[0]));
        gl!(app, glBufferData(SHADER_STORAGE_BUFFER, corners.len() * 4, &corners[..], STATIC_DRAW));
        gl!(app, glBindBuffer(SHADER_STORAGE_BUFFER, buffers[1]));
        let colors = [1.0f32, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
        gl!(app, glBufferData(SHADER_STORAGE_BUFFER, 32, &colors[..], STATIC_DRAW));
        gl!(app, glBindBufferBase(SHADER_STORAGE_BUFFER, 3, buffers[0]));
        gl!(app, glBindBufferBase(SHADER_STORAGE_BUFFER, 5, buffers[1]));
        draw(app);
        app.check();
        app.expect(16, 24, GREEN);
        app.expect(48, 24, BLACK);
    });
}

#[test]
fn points_know_their_numbers() {
    everywhere(30, |app| {
        let vertex = "in vec2 at; flat out int number; void main() { number = gl_VertexID; gl_PointSize = 8.0;\n\
            gl_Position = vec4(at.x + float(gl_InstanceID), at.y, 0, 1); }";
        let fragment = "flat in int number; out vec4 color; void main() { color = vec4(0, number == 1, number == 0, 1); }";
        let p = app.program(&format!("{HEAD}{vertex}"), &format!("{HEAD}{fragment}"));
        let at = app.attribute(p, "at");
        app.floats(at, 2, &[0.0, 0.9, -0.5, 0.0]);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArraysInstanced(POINTS, 1, 1, 2));
        app.check();
        app.expect(16, 24, GREEN);
        app.expect(48, 24, GREEN);
        app.expect(32, 24, BLACK);
        app.expect(32, 45, BLACK);
    });
}

#[test]
fn a_part_of_a_depth_can_be_written() {
    everywhere(30, |app| {
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST));
        let near = [0u16; 64];
        let far = [0xffffu16; 8];
        gl!(
            app,
            glTexImage2D(TEXTURE_2D, 0, DEPTH_COMPONENT16, 8, 8, 0, DEPTH_COMPONENT, UNSIGNED_SHORT, &near)
        );
        gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 4, 2, 2, 4, DEPTH_COMPONENT, UNSIGNED_SHORT, &far));
        whole(app, "uniform highp sampler2D map; void main() { color = vec4(texture(map, uv).r, 1, 0, 1); }");
        draw(app);
        app.expect(4 * 8 + 4, 3 * 6 + 3, [255, 255, 0, 255]);
        app.expect(3 * 8 + 4, 3 * 6 + 3, GREEN);
        app.expect(4 * 8 + 4, 6 * 6 + 3, GREEN);
    });
}

#[test]
fn numbers_change_their_type_and_count() {
    everywhere(30, |app| {
        whole(
            app,
            "void main() { vec4 v = vec4(uv, uv) * 0.5 + 3.25; uvec3 a = uvec3(v); uint b = uint(v);\n\
             ivec2 c = ivec2(v); color = vec4(a == uvec3(3), b == 3u, c == ivec2(3), 1); }",
        );
        draw(app);
        app.expect(10, 10, WHITE);
    });
}

#[test]
fn a_part_of_a_texture_comes_from_a_buffer() {
    const PIXEL_UNPACK_BUFFER: u32 = 0x88ec;
    const UNPACK_ROW_LENGTH: u32 = 0xcf2;
    const UNPACK_ALIGNMENT: u32 = 0xcf5;
    everywhere(30, |app| {
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 4, 4, 0, RGBA, UNSIGNED_BYTE, &[9u8; 64]));
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(PIXEL_UNPACK_BUFFER, buffer));
        gl!(app, glPixelStorei(UNPACK_ROW_LENGTH, 4));
        gl!(app, glPixelStorei(UNPACK_ALIGNMENT, 1));
        // The last row of the part ends where the buffer ends.
        let bytes: Vec<u8> = (0..64).map(|i| i as u8 * 4).collect();
        gl!(app, glBufferData(PIXEL_UNPACK_BUFFER, 64, &bytes[..], DYNAMIC_DRAW));
        gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 2, 0, 2, 4, RGBA, UNSIGNED_BYTE, 8));
        gl!(app, glBindBuffer(PIXEL_UNPACK_BUFFER, 0));
        gl!(app, glPixelStorei(UNPACK_ROW_LENGTH, 0));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        let mut out = [0u8; 64];
        gl!(app, glReadPixels(0, 0, 4, 4, RGBA, UNSIGNED_BYTE, &mut out));
        app.check();
        for y in 0..4 {
            assert_eq!(out[y * 16..][..8], [9; 8], "row {y}");
            assert_eq!(out[y * 16 + 8..][..8], bytes[y * 16 + 8..][..8], "row {y}");
        }
    });
}

#[test]
fn a_part_of_a_texture_ends_with_its_buffer() {
    everywhere(30, |app| {
        app.clear([0.125, 0.25, 0.5, 1.0]);
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        let old = [255u8, 0, 0, 255].repeat(16);
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 4, 4, 0, RGBA, UNSIGNED_BYTE, &old[..]));
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(0x88ec, buffer));
        gl!(app, glPixelStorei(0x0cf2, 4));
        gl!(app, glPixelStorei(0x0cf5, 1));
        let new = [0u8, 255, 0, 255].repeat(16);
        gl!(app, glBufferData(0x88ec, 64, &new[..], 0x88e0));
        // Two of the four columns. The last one ends with the last byte of the buffer.
        gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 2, 0, 2, 4, RGBA, UNSIGNED_BYTE, 8u32));
        app.check();
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        let mut out = [7u8; 64];
        gl!(app, glReadPixels(0, 0, 4, 4, RGBA, UNSIGNED_BYTE, &mut out));
        app.check();
        let wanted: Vec<u8> = (0..64).map(|i| if i % 16 < 8 { old[i] } else { new[i] }).collect();
        assert_eq!(out[..], wanted[..], "{}", app.name);
    });
}

#[test]
fn layers_have_a_depth_with_a_point() {
    everywhere(30, |app| {
        whole(
            app,
            "precision highp sampler2DArray; uniform sampler2DArray deep; void main() { color = vec4(texture(deep, vec3(uv, uv.x < 0.5 ? 0.0 : 1.0)).r * 0.5 + 0.25, 0, 0, 1); }",
        );
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D_ARRAY, texture));
        gl!(app, glTexParameteri(TEXTURE_2D_ARRAY, TEXTURE_MIN_FILTER, NEAREST as i32));
        gl!(app, glTexParameteri(TEXTURE_2D_ARRAY, TEXTURE_MAG_FILTER, NEAREST as i32));
        // What lies outside of 0 to 1 is cut.
        let depths: Vec<f32> = [[0.25f32, 0.25, -0.5, -0.5], [0.75, 0.75, 1.5, 1.5]].concat();
        gl!(app, glTexImage3D(TEXTURE_2D_ARRAY, 0, 0x8cac, 2, 2, 2, 0, DEPTH_COMPONENT, FLOAT, &depths[..]));
        app.check();
        draw(app);
        app.expect(10, 10, [96, 0, 0, 255]);
        app.expect(50, 10, [159, 0, 0, 255]);
        app.expect(10, 40, [64, 0, 0, 255]);
        app.expect(50, 40, [191, 0, 0, 255]);
    });
}

/// Each card must take as many buffers as a shader may have.
#[test]
fn a_shader_reads_many_blocks() {
    everywhere(31, |app| {
        // With a counter, both are all that one shader can have.
        for (uniforms, storages) in [(16, 10), (10, 16)] {
            reads_blocks(app, uniforms, storages);
        }
    });
}

fn reads_blocks(app: &mut App, uniforms: usize, storages: usize) {
    let count = uniforms + storages;
    let list = |f: &dyn Fn(usize) -> String, by: &str, count| (0..count).map(f).collect::<Vec<_>>().join(by);
    let uniform = |i| format!("layout(std140, binding = {i}) uniform U{i} {{ vec4 u{i}; }};");
    let storage = |i| format!("layout(std430, binding = {i}) readonly buffer S{i} {{ vec4 s{i}; }};");
    let blocks = list(&uniform, "\n", uniforms) + "\n" + &list(&storage, "\n", storages);
    let sum = list(&|i| format!("u{i} + "), "", uniforms) + &list(&|i| format!("s{i}"), " + ", storages);
    let fragment = format!(
        "#version 310 es\nprecision highp float; out vec4 color;\n{blocks}\n\
         layout(binding = 0) uniform atomic_uint one;\n\
         void main() {{ color = {sum}; color.a = float(atomicCounter(one)); }}"
    );
    app.program(&WHOLE.replace("300 es", "310 es"), &fragment);
    app.clear([0.0, 0.0, 0.0, 0.0]);
    // Each block has a number of its own, so that one in a wrong place changes the sum.
    let whole = (1 << count.div_ceil(3)) as f32;
    let mut all = vec![0f32; 64 * count];
    (0..count).for_each(|i| all[64 * i + i % 3] = (1 << (i / 3)) as f32 / whole);
    let wanted = [0, 1, 2].map(|c| (0..count).map(|i| all[64 * i + c]).sum::<f32>() * 255.0);
    let buffer = app.object("glGenBuffers");
    gl!(app, glBindBuffer(UNIFORM_BUFFER, buffer));
    gl!(app, glBufferData(UNIFORM_BUFFER, all.len() * 4, &all[..], STATIC_DRAW));
    for i in 0..count {
        let (target, binding) =
            if i < uniforms { (UNIFORM_BUFFER, i) } else { (SHADER_STORAGE_BUFFER, i - uniforms) };
        gl!(app, glBindBufferRange(target, binding as u32, buffer, i as u32 * 256, 16));
    }
    let counter = app.object("glGenBuffers");
    gl!(app, glBindBufferBase(0x92c0u32, 0, counter));
    gl!(app, glBufferData(0x92c0u32, 4, &[1u32], STATIC_DRAW));
    app.check();
    draw(app);
    let [r, g, b] = wanted.map(|c| c.round() as u8);
    app.expect(20, 20, [r, g, b, 255]);
}

/// Blocks and buffers with attributes share the places that some cards have for a vertex shader.
#[test]
fn a_vertex_shader_reads_many_buffers() {
    everywhere(31, |app| {
        // All that a vertex shader can have. Three places are for its attributes.
        let (uniforms, storages) = (16, 8);
        // Each value has a number of its own: attributes from 1, then the blocks.
        let (mut names, mut checks) = (String::new(), String::new());
        for i in 1..16 {
            names += &format!("layout(location = {i}) in vec2 a{i};\n");
            checks += &format!("wrong += abs(a{i}.y - {i}.0);\n");
        }
        for i in 0..uniforms {
            names += &format!("layout(std140, binding = {i}) uniform U{i} {{ vec4 u{i}; }};\n");
            checks += &format!("wrong += abs(u{i}.x - {}.0);\n", 16 + i);
        }
        for i in 0..storages {
            names += &format!("layout(std430, binding = {i}) readonly buffer S{i} {{ vec4 s{i}; }};\n");
            checks += &format!("wrong += abs(s{i}.x - {}.0);\n", 16 + uniforms + i);
        }
        let vertex = format!(
            "#version 310 es\nlayout(location = 0) in vec2 at; out highp float bad;\n{names}\n\
             void main() {{ float wrong = 0.0;\n{checks}bad = wrong; gl_Position = vec4(at * 0.5 + a3.x, 0, 1); }}"
        );
        let fragment = "#version 310 es\nprecision highp float; in float bad; out vec4 color;\n\
            void main() { color = bad == 0.0 ? vec4(0, 1, 0, 1) : vec4(1, 0, 0, 1); }";
        app.program(&vertex, fragment);
        app.clear([0.0, 0.0, 1.0, 1.0]);
        let buffer = app.object("glGenBuffers");
        let mut all = vec![0f32; 64 * (uniforms + storages)];
        all.chunks_mut(64).enumerate().for_each(|(i, block)| block[0] = (16 + i) as f32);
        gl!(app, glBindBuffer(UNIFORM_BUFFER, buffer));
        gl!(app, glBufferData(UNIFORM_BUFFER, all.len() * 4, &all[..], STATIC_DRAW));
        for i in 0..uniforms + storages {
            let (target, binding) =
                if i < uniforms { (UNIFORM_BUFFER, i) } else { (SHADER_STORAGE_BUFFER, i - uniforms) };
            gl!(app, glBindBufferRange(target, binding as u32, buffer, i as u32 * 256, 16));
        }
        for i in 0..16u32 {
            let own = app.object("glGenBuffers");
            gl!(app, glBindBuffer(ARRAY_BUFFER, own));
            // The first one has the corners, number 2 never changes, and number 3 moves each second square.
            let values = match i {
                0 => SQUARE,
                3 => [-0.5, 3.0, 0.5, 3.0, 9.0, 9.0, 9.0, 9.0],
                _ => [9.0, i as f32, 9.0, i as f32, 9.0, i as f32, 9.0, i as f32],
            };
            gl!(app, glBufferData(ARRAY_BUFFER, 32, &values, STATIC_DRAW));
            gl!(app, glVertexAttribPointer(i, 2, FLOAT, 0, 0, 0));
            if i == 2 {
                gl!(app, glVertexAttrib4f(i, 9.0, 2.0, 9.0, 9.0));
            } else {
                gl!(app, glEnableVertexAttribArray(i));
            }
        }
        gl!(app, glVertexAttribDivisor(3, 1));
        app.check();
        gl!(app, glDrawArraysInstanced(TRIANGLE_STRIP, 0, 4, 2));
        for (x, y, color) in [(10, 10, GREEN), (50, 40, GREEN), (50, 10, BLUE), (10, 40, BLUE)] {
            app.expect(x, y, color);
        }
        // The same with indices.
        app.clear([0.0, 0.0, 1.0, 1.0]);
        let order = app.object("glGenBuffers");
        gl!(app, glBindBuffer(ELEMENT_ARRAY_BUFFER, order));
        gl!(app, glBufferData(ELEMENT_ARRAY_BUFFER, 12, &[0u16, 1, 2, 2, 1, 3], STATIC_DRAW));
        gl!(app, glDrawElementsInstanced(TRIANGLES, 6, UNSIGNED_SHORT, 0, 2));
        for (x, y, color) in [(10, 10, GREEN), (50, 40, GREEN), (50, 10, BLUE), (10, 40, BLUE)] {
            app.expect(x, y, color);
        }
    });
}

/// A point is a square for a card, and its number is still that of the vertex.
#[test]
fn points_know_their_index() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nin float level; flat out float red; void main() { gl_PointSize = 1.0; red = level;\n\
            gl_Position = vec4((float(gl_VertexID) + 0.5) / 32.0 - 1.0, 0.01, 0, 1); }";
        let fragment =
            format!("{HEAD}flat in float red; out vec4 color; void main() {{ color = vec4(red, 0, 0, 1); }}");
        let program = app.program(vertex, &fragment);
        let (level, buffer) = (app.attribute(program, "level"), app.object("glGenBuffers"));
        let levels: Vec<f32> = (0..64).map(|i| (100 + i) as f32 / 255.0).collect();
        gl!(app, glBindBuffer(ARRAY_BUFFER, buffer));
        gl!(app, glBufferData(ARRAY_BUFFER, 256, &levels[..], STATIC_DRAW));
        gl!(app, glEnableVertexAttribArray(level));
        gl!(app, glVertexAttribPointer(level, 1, FLOAT, false, 0, 0));
        let order = app.object("glGenBuffers");
        gl!(app, glBindBuffer(ELEMENT_ARRAY_BUFFER, order));
        let list = [40u16, 41, 42, 7, 63, 0, 1];
        gl!(app, glBufferData(ELEMENT_ARRAY_BUFFER, 14, &list, STATIC_DRAW));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawElements(POINTS, 7, UNSIGNED_SHORT, 0));
        let mut row = [0u8; 256];
        gl!(app, glReadPixels(0, 24, 64, 1, RGBA, UNSIGNED_BYTE, &mut row));
        let wanted = |x: u16| if list.contains(&x) { 100 + x as u8 } else { 0 };
        let red: Vec<u8> = row.iter().step_by(4).copied().collect();
        assert_eq!(red, (0..64).map(wanted).collect::<Vec<_>>(), "{}", app.name);
    });
}
