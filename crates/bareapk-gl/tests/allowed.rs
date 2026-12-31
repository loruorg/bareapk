//! Combinations that OpenGL ES allows and that a graphics card has no equal for. None of them may cost another draw.

mod common;

use common::words::*;
use common::{App, BLACK, BLUE, GREEN, RED as R, everywhere};

const VERTEX: &str = "attribute vec4 at; void main() { gl_Position = at; }";
const COLORED: &str = "precision mediump float; uniform vec4 color; void main() { gl_FragColor = color; }";
const TEXTURED: &str = "precision mediump float; uniform sampler2D map; void main() { gl_FragColor = texture2D(map, vec2(0.25)); }";
/// A square over the whole window, as a strip.
const SQUARE: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

const MAX_ANISOTROPY: u32 = 0x84fe;
const POLYGON_OFFSET_FILL: u32 = 0x8037;
const NEAREST_MIPMAP_LINEAR: u32 = 0x2702;
const LINEAR_MIPMAP_NEAREST: u32 = 0x2701;

/// Fills the window with green in the same batch as what came before, and looks if it arrives.
fn draws_after_it(app: &mut App, plain: u32, what: &str) {
    gl!(app, glUseProgram(plain));
    let (color, at) = (app.uniform(plain, "color"), app.attribute(plain, "at"));
    gl!(app, glBindBuffer(ARRAY_BUFFER, 0));
    gl!(app, glBindBuffer(ELEMENT_ARRAY_BUFFER, 0));
    app.floats(at, 2, &SQUARE);
    gl!(app, glUniform4f(color, 0.0, 1.0, 0.0, 1.0));
    gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
    assert_eq!((app.pixel(1, 1), app.pixel(62, 46)), (GREEN, GREEN), "{} after {what}", app.name);
}

/// A texture with four red texels in its first level, and red ones in the second.
fn red_texture(app: &mut App) -> u32 {
    let texture = app.object("glGenTextures");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 2, 2, 0, RGBA, UNSIGNED_BYTE, &[R; 4]));
    gl!(app, glTexImage2D(TEXTURE_2D, 1, RGBA, 1, 1, 0, RGBA, UNSIGNED_BYTE, &[R; 1]));
    texture
}

#[test]
fn each_filter_can_have_a_ratio_for_slanted_surfaces() {
    everywhere(20, |app| {
        let (plain, textured) = (app.program(VERTEX, COLORED), app.program(VERTEX, TEXTURED));
        let at = app.attribute(textured, "at");
        let small = [
            NEAREST,
            LINEAR,
            NEAREST_MIPMAP_NEAREST,
            LINEAR_MIPMAP_NEAREST,
            NEAREST_MIPMAP_LINEAR,
            LINEAR_MIPMAP_LINEAR,
        ];
        for (min, mag) in small.into_iter().flat_map(|min| [(min, NEAREST), (min, LINEAR)]) {
            app.clear([0.0, 0.0, 0.0, 1.0]);
            red_texture(app);
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, min));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, mag));
            gl!(app, glTexParameterf(TEXTURE_2D, MAX_ANISOTROPY, 16.0));
            gl!(app, glUseProgram(textured));
            app.floats(at, 2, &SQUARE);
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            assert_eq!(app.pixel(30, 20), R, "{}: {min:#x} {mag:#x}", app.name);
            draws_after_it(app, plain, "a texture");
        }
    });
}

#[test]
fn lines_ignore_the_offset_of_triangles() {
    everywhere(20, |app| {
        let plain = app.program(VERTEX, COLORED);
        let (color, at) = (app.uniform(plain, "color"), app.attribute(plain, "at"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glEnable(DEPTH_TEST));
        gl!(app, glDepthFunc(ALWAYS));
        gl!(app, glEnable(POLYGON_OFFSET_FILL));
        gl!(app, glPolygonOffset(1.0, 2.0));
        gl!(app, glUniform4f(color, 0.0, 0.0, 1.0, 1.0));
        app.floats(at, 2, &[-1.0, 0.02, 1.0, 0.02]);
        gl!(app, glDrawArrays(LINES, 0, 2));
        assert_eq!((app.pixel(30, 24), app.pixel(30, 30)), (BLUE, BLACK), "{}", app.name);
        app.floats(at, 2, &[0.0, 0.5]);
        gl!(app, glDrawArrays(POINTS, 0, 1));
        draws_after_it(app, plain, "lines with an offset");
    });
}

#[test]
fn a_viewport_can_lie_far_outside() {
    everywhere(20, |app| {
        let plain = app.program(VERTEX, COLORED);
        let (color, at) = (app.uniform(plain, "color"), app.attribute(plain, "at"));
        gl!(app, glUniform4f(color, 1.0, 0.0, 0.0, 1.0));
        app.floats(at, 2, &SQUARE);
        for (x, y, width, height) in [
            (-100_000, 0, 64, 48),
            (0, 1 << 30, 64, 48),
            (i32::MAX, i32::MIN, 1 << 20, 1 << 20),
            (16000, 16000, 8000, 8000),
        ] {
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glViewport(x, y, width, height));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            gl!(app, glViewport(0, 0, 64, 48));
            assert_eq!(app.pixel(30, 20), BLACK, "{}: {x} {y}", app.name);
            draws_after_it(app, plain, "a viewport outside");
            gl!(app, glUniform4f(color, 1.0, 0.0, 0.0, 1.0));
        }
    });
}

#[test]
fn vertices_can_lie_behind_the_end_of_a_buffer() {
    everywhere(20, |app| {
        let plain = app.program(VERTEX, COLORED);
        let (color, at) = (app.uniform(plain, "color"), app.attribute(plain, "at"));
        let (vertices, indices) = (app.object("glGenBuffers"), app.object("glGenBuffers"));
        for offset in [0, 24, 32, 36, 4096, 1 << 20] {
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glBindBuffer(ARRAY_BUFFER, vertices));
            gl!(app, glBufferData(ARRAY_BUFFER, 32, &SQUARE, STATIC_DRAW));
            gl!(app, glEnableVertexAttribArray(at));
            gl!(app, glVertexAttribPointer(at, 2, FLOAT, false, 8, offset));
            gl!(app, glBindBuffer(ELEMENT_ARRAY_BUFFER, indices));
            gl!(app, glBufferData(ELEMENT_ARRAY_BUFFER, 12, &[0u16, 1, 2, 3, 200, 60000], STATIC_DRAW));
            gl!(app, glUniform4f(color, 1.0, 0.0, 0.0, 1.0));
            // Nobody knows what these show, but they may cost nothing else.
            gl!(app, glDrawElements(TRIANGLES, 6, UNSIGNED_SHORT, 0));
            gl!(app, glDrawElements(TRIANGLES, 6, UNSIGNED_SHORT, 6));
            gl!(app, glDrawElements(TRIANGLES, 60, UNSIGNED_SHORT, 0));
            gl!(app, glDrawElements(TRIANGLES, 3, UNSIGNED_SHORT, 4096));
            gl!(app, glDrawArrays(TRIANGLES, 0, 3000));
            gl!(app, glDrawArrays(TRIANGLES, 3000, 3));
            app.take_error();
            app.take_notes();
            draws_after_it(app, plain, "vertices without a buffer");
        }
    });
}

#[test]
fn pictures_of_a_framebuffer_can_differ_or_be_the_same() {
    everywhere(30, |app| {
        const BOTH: [u32; 2] = [COLOR_ATTACHMENT0, COLOR_ATTACHMENT0 + 1];
        let plain = app.program(VERTEX, COLORED);
        let two = app.program(
            "#version 300 es\nin vec4 at; void main() { gl_Position = at; }",
            "#version 300 es\nprecision mediump float; layout(location = 0) out vec4 a; layout(location = 1) out vec4 b;\n\
             void main() { a = vec4(1, 0, 0, 1); b = vec4(1, 0, 0, 1); }",
        );
        let at = app.attribute(two, "at");
        app.floats(at, 2, &SQUARE);
        let framebuffer = app.object("glGenFramebuffers");
        for sizes in [[16, 32], [32, 16], [16, 16]] {
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glUseProgram(two));
            gl!(app, glBindFramebuffer(FRAMEBUFFER, framebuffer));
            let mut last = 0;
            for (point, size) in BOTH.into_iter().zip(sizes) {
                // The last pair is one picture at two places.
                if sizes[0] != sizes[1] || last == 0 {
                    last = app.object("glGenTextures");
                    gl!(app, glBindTexture(TEXTURE_2D, last));
                    gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, size, size, 0, RGBA, UNSIGNED_BYTE, 0));
                }
                gl!(app, glFramebufferTexture2D(FRAMEBUFFER, point, TEXTURE_2D, last, 0));
            }
            gl!(app, glDrawBuffers(2, &BOTH));
            let state = gl!(app, glCheckFramebufferStatus(FRAMEBUFFER)) as u32;
            app.floats(at, 2, &SQUARE);
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            // An app that asks gets a true answer.
            let error = app.take_error();
            assert_eq!(error == 0, state == FRAMEBUFFER_COMPLETE, "{}: {sizes:?} {state:#x}", app.name);
            if state == FRAMEBUFFER_COMPLETE {
                assert_eq!(app.pixel(8, 8), R, "{}: {sizes:?}", app.name);
            }
            app.take_notes();
            gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
            draws_after_it(app, plain, "a framebuffer with two pictures");
        }
    });
}
