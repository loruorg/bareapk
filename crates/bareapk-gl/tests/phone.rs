//! An app that sees the graphics card of a phone: its names, and what its extensions promise.

mod common;

use std::ffi::{CStr, CString, c_char};
use std::sync::Arc;

use bareapk_gl::names::{Card, Names};
use common::words::*;
use common::{App, everywhere};

const HEAD: &str = "#version 310 es\nprecision highp float; precision highp int;\n";
const VERSION: u32 = 0x1f02;
const EXTENSIONS: u32 = 0x1f03;

fn phone(app: &mut App, extensions: &[&str]) {
    let card = Card {
        vendor: Some("ARM".into()),
        renderer: Some("Mali-G715".into()),
        version: Some("OpenGL ES 3.2 v1.r44p0".into()),
        extensions: Some(extensions.iter().map(|e| (*e).to_owned()).collect()),
        limits: vec![
            ("GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT".into(), 16),
            ("GL_SHADER_STORAGE_BUFFER_OFFSET_ALIGNMENT".into(), 16),
            ("GL_MAX_TEXTURE_SIZE".into(), 16384),
        ],
        ..Card::default()
    };
    app.context().names = Arc::new(Names::of(card).expect("a phone that we can be"));
}

fn text(app: &mut App, what: u32) -> String {
    let at = gl!(app, glGetString(what));
    // SAFETY: the text stays as long as the context, and it ends with a zero.
    unsafe { CStr::from_ptr(at as usize as *const c_char) }.to_str().unwrap().to_owned()
}

fn number(app: &mut App, what: u32) -> i32 {
    let mut out = [-1i32];
    gl!(app, glGetIntegerv(what, &mut out));
    out[0]
}

/// Draws a square over the window, which the clears before left as it is.
fn cover(app: &mut App, program: u32) {
    gl!(app, glUseProgram(program));
    gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
}

const WHOLE: &str = "#version 310 es\nvoid main() { vec2 uv = vec2(gl_VertexID & 1, gl_VertexID >> 1); gl_Position = vec4(uv * 2.0 - 1.0, 0, 1); }";

#[test]
fn a_phone_has_its_own_texts_and_limits() {
    everywhere(32, |app| {
        phone(app, &["GL_KHR_debug", "GL_ARM_mali_shader_binary"]);
        assert_eq!(text(app, VERSION), "OpenGL ES 3.2 v1.r44p0");
        assert_eq!(text(app, EXTENSIONS), "GL_KHR_debug");
        let (count, largest, alignment) = (0x821d, 0xd33, 0x8a34);
        assert_eq!([count, largest, alignment].map(|what| number(app, what)), [1, 16384, 16]);
        // A texture of the largest size is no error, and a larger one is.
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexStorage2D(TEXTURE_2D, 1, RGBA8, 16384, 2));
        app.check();
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 16385, 1, 0, RGBA, UNSIGNED_BYTE, 0usize));
        assert_ne!(app.take_error(), 0);
    });
}

#[test]
fn blocks_of_a_phone_lie_close_together() {
    everywhere(31, |app| {
        phone(app, &[]);
        let fragment = format!(
            "{HEAD}layout(std140, binding = 0) uniform A {{ vec4 c; }}; out vec4 color; void main() {{ color = c; }}"
        );
        let program = app.program(WHOLE, &fragment);
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(UNIFORM_BUFFER, buffer));
        let colors: [f32; 12] = [1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0];
        gl!(app, glBufferData(UNIFORM_BUFFER, 48, &colors, STATIC_DRAW));
        for (i, wanted) in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]].into_iter().enumerate() {
            gl!(app, glBindBufferRange(UNIFORM_BUFFER, 0, buffer, 16 * i, 16));
            cover(app, program);
            app.expect(20, 20, wanted);
        }
    });
}

#[test]
fn a_shader_reads_the_color_of_its_pixel() {
    everywhere(31, |app| {
        phone(app, &["GL_EXT_shader_framebuffer_fetch", "GL_ARM_shader_framebuffer_fetch"]);
        let more = "#version 310 es\n#extension GL_EXT_shader_framebuffer_fetch : require\nprecision highp float;\n\
             layout(location = 0) inout vec4 color; void main() { color = vec4(color.g, color.r + 0.25, color.b, 1.0); }";
        let more = app.program(WHOLE, more);
        let mut count = [-1i32];
        gl!(app, glGetProgramiv(more, 0x8b86, &mut count));
        assert_eq!(count[0], 0, "the app sees a uniform of ours");
        app.clear([0.25, 0.5, 0.75, 1.0]);
        cover(app, more);
        app.expect(10, 10, [128, 128, 191, 255]);
        // The next draw sees what this one has made, only inside of the scissor.
        gl!(app, glEnable(0xc11));
        gl!(app, glScissor(0, 0, 32, 48));
        cover(app, more);
        gl!(app, glDisable(0xc11));
        app.expect(10, 10, [128, 191, 191, 255]);
        app.expect(50, 10, [128, 128, 191, 255]);
        let old = "#extension GL_ARM_shader_framebuffer_fetch : enable\nprecision mediump float;\n\
                   void main() { gl_FragColor = vec4(1.0) - gl_LastFragColorARM; gl_FragColor.a = 1.0; }";
        let plain = "attribute vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        let old = app.program(plain, old);
        gl!(app, glUseProgram(old));
        let at = app.attribute(old, "at");
        app.floats(at, 2, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(50, 10, [127, 127, 64, 255]);
    });
}

#[test]
fn a_texture_gets_samples_behind_it() {
    everywhere(31, |app| {
        phone(app, &["GL_EXT_multisampled_render_to_texture"]);
        // A triangle whose long side cuts pixels in two.
        let corner = "#version 310 es\nvoid main() { vec2 uv = vec2(gl_VertexID & 1, gl_VertexID >> 1); gl_Position = vec4(uv * 2.0 - 1.0, 0, 1); }";
        let white = format!("{HEAD}out vec4 color; void main() {{ color = vec4(1.0); }}");
        let white = app.program(corner, &white);
        let show = format!(
            "{HEAD}uniform sampler2D t; out vec4 color; void main() {{ color = texelFetch(t, ivec2(gl_FragCoord.xy), 0); }}"
        );
        let show = app.program(WHOLE, &show);
        let (texture, frame, depth) =
            (app.object("glGenTextures"), app.object("glGenFramebuffers"), app.object("glGenRenderbuffers"));
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexStorage2D(TEXTURE_2D, 1, RGBA8, 32, 32));
        gl!(app, glBindRenderbuffer(RENDERBUFFER, depth));
        gl!(app, glRenderbufferStorageMultisampleEXT(RENDERBUFFER, 4, DEPTH24_STENCIL8, 32, 32));
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(
            app,
            glFramebufferTexture2DMultisampleEXT(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0, 4)
        );
        gl!(app, glFramebufferRenderbuffer(FRAMEBUFFER, DEPTH_STENCIL_ATTACHMENT, RENDERBUFFER, depth));
        assert_eq!(gl!(app, glCheckFramebufferStatus(FRAMEBUFFER)) as u32, FRAMEBUFFER_COMPLETE);
        gl!(app, glViewport(0, 0, 32, 32));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glUseProgram(white));
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        // The app reads the framebuffer, which has one sample for each pixel in its eyes.
        let mut pixel = [0u8; 4];
        let mut read = |app: &mut App, x: i32, y: i32| {
            gl!(app, glReadPixels(x, y, 1, 1, RGBA, UNSIGNED_BYTE, &mut pixel));
            pixel[0]
        };
        assert_eq!((read(app, 3, 3), read(app, 30, 30)), (255, 0));
        let edge = read(app, 16, 15);
        assert!((1..255).contains(&edge), "the edge is {edge}");
        // A draw after that goes on with the samples, and a shader reads the texture.
        gl!(app, glEnable(0xc11));
        gl!(app, glScissor(28, 28, 4, 4));
        cover(app, white);
        gl!(app, glDisable(0xc11));
        gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
        cover(app, show);
        assert_eq!((read(app, 3, 3), read(app, 30, 30), read(app, 16, 15)), (255, 255, edge));
    });
}

#[test]
fn questions_about_time_have_an_answer() {
    everywhere(31, |app| {
        let (elapsed, stamp, counter) = (0x88bf, 0x8e28, 0x91b1);
        let [first, second] = [app.object("glGenQueries"), app.object("glGenQueries")];
        gl!(app, glBeginQueryEXT(elapsed, first));
        app.clear([0.0; 4]);
        gl!(app, glEndQueryEXT(elapsed));
        gl!(app, glQueryCounterEXT(second, stamp));
        let (mut ready, mut time) = ([0i32], [0u64]);
        gl!(app, glGetQueryObjectivEXT(second, QUERY_RESULT_AVAILABLE, &mut ready));
        gl!(app, glGetQueryObjectui64vEXT(second, QUERY_RESULT, &mut time));
        assert!(ready[0] == 1 && time[0] > 0, "{ready:?} {time:?}");
        assert_eq!(number(app, 0x8fbb), 0);
        gl!(app, glMaxShaderCompilerThreadsKHR(2));
        let shader = app.shader(VERTEX_SHADER, WHOLE);
        gl!(app, glGetShaderiv(shader, counter, &mut ready));
        assert_eq!(ready[0], 1);
        let name = CString::new("whole").unwrap();
        gl!(app, glLabelObjectEXT(0x8b48, shader, 0, name.as_c_str()));
        let (mut length, mut label) = ([0i32], [0u8; 9]);
        gl!(app, glGetObjectLabelEXT(0x8b48, shader, 9, &mut length, &mut label));
        assert_eq!((length[0], &label[..6]), (5, &b"whole\0"[..]));
    });
}

#[test]
fn a_shader_writes_into_a_part_of_a_buffer() {
    everywhere(31, |app| {
        phone(app, &[]);
        let text = "#version 310 es\nlayout(local_size_x = 1) in;\nlayout(std430, binding = 0) readonly buffer A { uint from[4]; };\n\
                    layout(std430, binding = 1) buffer B { uint to[4]; };\n\
                    void main() { for (int i = 0; i < 4; ++i) to[i] += from[i]; }";
        let program = gl!(app, glCreateProgram()) as u32;
        let shader = app.shader(COMPUTE_SHADER, text);
        gl!(app, glAttachShader(program, shader));
        app.link(program);
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(SHADER_STORAGE_BUFFER, buffer));
        let start: [u32; 16] = std::array::from_fn(|i| i as u32);
        gl!(app, glBufferData(SHADER_STORAGE_BUFFER, 64, &start, DYNAMIC_DRAW));
        gl!(app, glBindBufferRange(SHADER_STORAGE_BUFFER, 0, buffer, 16, 16));
        gl!(app, glBindBufferRange(SHADER_STORAGE_BUFFER, 1, buffer, 48, 16));
        gl!(app, glUseProgram(program));
        for _ in 0..2 {
            gl!(app, glDispatchCompute(1, 1, 1));
            gl!(app, glMemoryBarrier(u32::MAX));
        }
        let at = gl!(app, glMapBufferRange(SHADER_STORAGE_BUFFER, 0, 64, MAP_READ_BIT));
        // SAFETY: the function gives the address of this many bytes.
        let got = unsafe { std::slice::from_raw_parts(at as usize as *const u32, 16) }.to_vec();
        gl!(app, glUnmapBuffer(SHADER_STORAGE_BUFFER));
        let mut wanted = start;
        (0..4).for_each(|i| wanted[12 + i] += 2 * start[4 + i]);
        assert_eq!(got, wanted);
    });
}

#[test]
fn a_layer_of_a_deep_texture_is_a_target() {
    everywhere(31, |app| {
        phone(app, &["GL_OES_texture_3D"]);
        let (texture, frame) = (app.object("glGenTextures"), app.object("glGenFramebuffers"));
        gl!(app, glBindTexture(TEXTURE_3D, texture));
        gl!(app, glTexStorage3D(TEXTURE_3D, 1, RGBA8, 8, 8, 4));
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        for layer in 0..4 {
            gl!(
                app,
                glFramebufferTexture3DOES(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_3D, texture, 0, layer)
            );
            app.clear([layer as f32 / 4.0, 0.0, 0.0, 1.0]);
        }
        let mut pixel = [0u8; 4];
        gl!(app, glFramebufferTexture3DOES(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_3D, texture, 0, 2));
        gl!(app, glReadPixels(1, 1, 1, 1, RGBA, UNSIGNED_BYTE, &mut pixel));
        assert!(pixel[0].abs_diff(128) < 2, "{pixel:?}");
        app.check();
        gl!(app, glFramebufferTexture3DOES(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0, 2));
        assert_ne!(app.take_error(), 0);
    });
}

#[test]
fn each_stage_has_all_uniforms_of_a_phone() {
    everywhere(31, |app| {
        phone(app, &[]);
        // The number that says which one is the last needs a place too.
        let vertex = format!(
            "{HEAD}uniform vec4 places[4095]; uniform int last; void main() {{ \
             vec2 uv = vec2(gl_VertexID & 1, gl_VertexID >> 1); gl_Position = vec4(uv * 2.0 - 1.0, 0, 1) * places[last]; }}"
        );
        let fragment = format!(
            "{HEAD}uniform vec4 colors[4095]; uniform int last; out vec4 color; void main() {{ \
             color = colors[last - int(gl_FragCoord.x) / 32] + colors[7]; }}"
        );
        let program = app.program(&vertex, &fragment);
        gl!(app, glUseProgram(program));
        let last = app.uniform(program, "last");
        gl!(app, glUniform1i(last, 4094));
        for (name, value) in [
            ("places[4094]", [1.0f32, 1.0, 1.0, 1.0]),
            ("colors[4094]", [1.0, 0.0, 0.0, 1.0]),
            ("colors[4093]", [0.0, 1.0, 0.0, 1.0]),
            ("colors[7]", [0.0, 0.0, 1.0, 0.0]),
        ] {
            let place = app.uniform(program, name);
            gl!(app, glUniform4fv(place, 1, &value));
        }
        cover(app, program);
        app.expect(10, 20, [255, 0, 255, 255]);
        app.expect(40, 20, [0, 255, 255, 255]);
    });
}

#[test]
fn colors_go_into_a_picture_without_the_curve() {
    const FRAMEBUFFER_SRGB: u32 = 0x8db9;
    everywhere(31, |app| {
        phone(app, &["GL_EXT_sRGB_write_control"]);
        let [texture, framebuffer] = ["glGenTextures", "glGenFramebuffers"].map(|name| app.object(name));
        gl!(app, glBindTexture(TEXTURE_2D, texture));
        gl!(app, glTexStorage2D(TEXTURE_2D, 1, 0x8c43, 64, 48));
        gl!(app, glBindFramebuffer(FRAMEBUFFER, framebuffer));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0));
        let half = format!("{HEAD}out vec4 color; void main() {{ color = vec4(0.5, 0.5, 0.5, 1); }}");
        let half = app.program(WHOLE, &half);
        assert_eq!(gl!(app, glIsEnabled(FRAMEBUFFER_SRGB)), 1);
        for (on, wanted) in [(true, 188), (false, 128), (true, 188)] {
            if on {
                gl!(app, glEnable(FRAMEBUFFER_SRGB));
            } else {
                gl!(app, glDisable(FRAMEBUFFER_SRGB));
            }
            app.clear([0.5, 0.5, 0.5, 1.0]);
            app.expect(10, 10, [wanted, wanted, wanted, 255]);
            app.clear([0.0, 0.0, 0.0, 1.0]);
            cover(app, half);
            app.expect(10, 10, [wanted, wanted, wanted, 255]);
        }
    });
}

#[test]
fn an_offset_of_the_depth_has_an_end() {
    everywhere(31, |app| {
        phone(app, &["GL_EXT_polygon_offset_clamp"]);
        let vertex = format!(
            "{HEAD}uniform float depth; void main() {{ vec2 uv = vec2(gl_VertexID & 1, gl_VertexID >> 1); \
             gl_Position = vec4(uv * 2.0 - 1.0, depth * 2.0 - 1.0, 1); }}"
        );
        let fragment = format!("{HEAD}uniform vec4 tint; out vec4 color; void main() {{ color = tint; }}");
        let program = app.program(&vertex, &fragment);
        gl!(app, glUseProgram(program));
        let [depth, tint] = ["depth", "tint"].map(|name| app.uniform(program, name));
        gl!(app, glEnable(DEPTH_TEST));
        gl!(app, glEnable(0x8037));
        // The units bring the second square from 0.5 to the eye, and the end keeps it at 0.4, behind the first one.
        for (most, wanted) in [(0.0f32, [0, 255, 0, 255]), (-0.1, [255, 0, 0, 255]), (0.1, [0, 255, 0, 255])]
        {
            gl!(app, glPolygonOffset(0.0f32, 0.0f32));
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glClear(DEPTH_BUFFER_BIT));
            gl!(app, glUniform1f(depth, 0.35f32));
            gl!(app, glUniform4f(tint, 1.0f32, 0.0f32, 0.0f32, 1.0f32));
            cover(app, program);
            gl!(app, glPolygonOffsetClampEXT(0.0f32, -8_388_608.0f32, most));
            gl!(app, glUniform1f(depth, 0.5f32));
            gl!(app, glUniform4f(tint, 0.0f32, 1.0f32, 0.0f32, 1.0f32));
            cover(app, program);
            app.expect(20, 20, wanted);
        }
    });
}

#[test]
fn a_texture_has_ten_bits_of_each_color() {
    everywhere(31, |app| {
        phone(app, &["GL_EXT_texture_type_2_10_10_10_REV"]);
        let vertex = "attribute vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        let fragment = "precision mediump float; uniform sampler2D t; void main() { gl_FragColor = texture2D(t, vec2(0.5)); }";
        let program = app.program(vertex, fragment);
        gl!(app, glUseProgram(program));
        let at = app.attribute(program, "at");
        app.floats(at, 2, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0]);
        let texel = [1023u32 | 614 << 10 | 1 << 30];
        for (format, alpha) in [(RGBA, 85), (RGB, 255)] {
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST));
            gl!(app, glTexImage2D(TEXTURE_2D, 0, format, 1, 1, 0, format, 0x8368, &texel));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            app.expect(20, 20, [255, 153, 0, alpha]);
        }
    });
}
