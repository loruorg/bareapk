//! Pictures with several samples for each pixel.

mod common;

use common::words::*;
use common::{App, everywhere};

const HEAD: &str = "#version 320 es\nprecision highp float;\n";
const VERTEX: &str = "#version 320 es\nin vec4 at; void main() { gl_Position = at; }";
const GREATER: u32 = 0x204;
const INCR: u32 = 0x1e02;
const ONE: u32 = 1;
const SIZE: (i32, i32) = (63, 47);

/// A picture with four samples, a depth and a stencil. Its size is odd, so groups of pixels lie across its borders.
fn picture(app: &mut App) -> u32 {
    let frame = app.object("glGenFramebuffers");
    gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
    for (format, place) in [(RGBA8, COLOR_ATTACHMENT0), (DEPTH24_STENCIL8, DEPTH_STENCIL_ATTACHMENT)] {
        let buffer = app.object("glGenRenderbuffers");
        gl!(app, glBindRenderbuffer(RENDERBUFFER, buffer));
        gl!(app, glRenderbufferStorageMultisample(RENDERBUFFER, 4, format, SIZE.0, SIZE.1));
        gl!(app, glFramebufferRenderbuffer(FRAMEBUFFER, place, RENDERBUFFER, buffer));
    }
    assert_eq!(gl!(app, glCheckFramebufferStatus(FRAMEBUFFER)) as u32, FRAMEBUFFER_COMPLETE);
    frame
}

/// The mean of all samples.
fn joined(app: &mut App, frame: u32) -> Vec<u8> {
    gl!(app, glBindFramebuffer(READ_FRAMEBUFFER, frame));
    gl!(app, glBindFramebuffer(DRAW_FRAMEBUFFER, 0));
    gl!(app, glDisable(SCISSOR_TEST));
    let (w, h) = SIZE;
    gl!(app, glBlitFramebuffer(0, 0, w, h, 0, 0, w, h, COLOR_BUFFER_BIT, NEAREST));
    gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
    app.pixels()
}

/// Draws shapes that share pixels and samples in many ways.
fn shapes(app: &mut App, fragment: &str) -> Vec<u8> {
    let p = app.program(VERTEX, &format!("{HEAD}uniform vec4 paint; out vec4 color; {fragment}"));
    let (at, paint) = (app.attribute(p, "at"), app.uniform(p, "paint"));
    let frame = picture(app);
    app.clear([0.1, 0.2, 0.3, 1.0]);
    let shape = |app: &mut App, color: [f32; 4], corners: &[f32]| {
        gl!(app, glUniform4f(paint, color[0], color[1], color[2], color[3]));
        app.floats(at, 3, corners);
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, corners.len() as i32 / 3));
    };
    gl!(app, glEnable(DEPTH_TEST));
    gl!(app, glDepthFunc(LESS));
    gl!(app, glEnable(STENCIL_TEST));
    gl!(app, glStencilFunc(ALWAYS, 0, 0xff));
    gl!(app, glStencilOp(KEEP, KEEP, INCR));
    // Flat, with edges between pixels, then two that lean and cut each other.
    shape(app, [1.0, 0.0, 0.0, 1.0], &[-0.71, -0.63, 0.2, 0.52, -0.63, 0.2, -0.71, 0.4, 0.2, 0.52, 0.4, 0.2]);
    shape(app, [0.0, 1.0, 0.0, 1.0], &[-0.9, -0.9, -0.5, 0.9, -0.2, 0.9, 0.0, 0.9, 0.3]);
    shape(app, [0.0, 0.0, 1.0, 1.0], &[-0.9, 0.8, 0.7, 0.8, 0.9, -0.6, 0.1, -0.9, 0.1]);
    // Pixels and samples that got two shapes, with a half transparent color.
    gl!(app, glDisable(DEPTH_TEST));
    gl!(app, glStencilFunc(LESS, 1, 0xff));
    gl!(app, glEnable(BLEND));
    gl!(app, glBlendFunc(SRC_ALPHA, ONE_MINUS_SRC_ALPHA));
    shape(app, [1.0, 1.0, 1.0, 0.5], &[-1.0, -1.0, 0.0, 1.0, -1.0, 0.0, -1.0, 1.0, 0.0, 1.0, 1.0, 0.0]);
    gl!(app, glDisable(BLEND));
    gl!(app, glDisable(STENCIL_TEST));
    // A part of the picture starts again, with borders inside of groups. Only two colors of it change in the second one.
    gl!(app, glEnable(SCISSOR_TEST));
    gl!(app, glScissor(11, 7, 14, 21));
    app.clear([0.5, 0.5, 0.0, 1.0]);
    gl!(app, glScissor(20, 20, 43, 9));
    gl!(app, glColorMask(true, false, true, true));
    app.clear([0.0, 0.0, 0.8, 1.0]);
    gl!(app, glColorMask(true, true, true, true));
    gl!(app, glDisable(SCISSOR_TEST));
    gl!(app, glEnable(DEPTH_TEST));
    gl!(app, glDepthFunc(GREATER));
    shape(app, [0.0, 1.0, 1.0, 1.0], &[-0.3, -0.8, 0.9, 0.95, -0.7, 0.9, 0.3, 0.9, 0.2]);
    joined(app, frame)
}

/// A shader that names its samples makes the processor look at each of them. The short way has to give the same picture.
#[test]
fn both_ways_through_the_samples_are_the_same() {
    everywhere(32, |app| {
        let short = shapes(app, "void main() { color = paint; }");
        let long = shapes(app, "void main() { color = paint; gl_SampleMask[0] = 15; }");
        assert_eq!(short.len(), long.len());
        let wrong = short.iter().zip(&long).position(|(a, b)| a != b).map(|i| (i / 4 % 64, i / 256));
        assert_eq!(wrong, None, "{}: the pictures differ first at this pixel", app.name);
        let colors = short.as_chunks::<4>().0.iter().collect::<std::collections::HashSet<_>>().len();
        assert!(colors > 12, "{}: only {colors} colors", app.name);
    });
}

#[test]
fn a_shader_can_run_for_each_sample() {
    everywhere(32, |app| {
        let square = [-1.0f32, -1.0, 0.0, 1.0, -1.0, 0.0, -1.0, 1.0, 0.0, 1.0, 1.0, 0.0];
        for (fragment, wanted) in [
            ("void main() { color = vec4(gl_SampleID == 1, gl_SampleID > 1, 1, 1); }", [64, 128, 255, 255]),
            // The samples lie at different places, and their mean is the middle of the pixel.
            ("void main() { color = vec4(fract(gl_FragCoord.xy), gl_SampleID < 0, 1); }", [128, 128, 0, 255]),
        ] {
            let p = app.program(VERTEX, &format!("{HEAD}out vec4 color; {fragment}"));
            let at = app.attribute(p, "at");
            let frame = picture(app);
            app.clear([0.0, 0.0, 0.0, 1.0]);
            app.floats(at, 3, &square);
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            joined(app, frame);
            app.expect(20, 20, wanted);
        }
    });
}

/// Shapes that stand upright, one behind the other, as user interfaces draw them.
fn layers(app: &mut App, end: &str) -> Vec<u8> {
    let vertex =
        "#version 320 es\nin vec4 at; out vec2 uv; void main() { uv = at.xy * 0.5 + 0.5; gl_Position = at; }";
    let head = format!("{HEAD}in vec2 uv; uniform vec4 paint; uniform sampler2D map; out vec4 color;");
    let plain = app.program(vertex, &format!("{head} void main() {{ color = paint; {end} }}"));
    let textured =
        app.program(vertex, &format!("{head} void main() {{ color = texture(map, uv) * paint; {end} }}"));
    let texture = app.object("glGenTextures");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    let texels: Vec<u8> = (0..16u8).flat_map(|i| [i * 16, 255 - i * 9, 77, 200 + i]).collect();
    gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 4, 4, 0, RGBA, UNSIGNED_BYTE, &texels[..]));
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, LINEAR));
    let frame = picture(app);
    app.clear([0.1, 0.2, 0.3, 1.0]);
    let shape =
        |app: &mut App, program: u32, color: [f32; 4], [x, y, right, top]: [f32; 4], lean: f32, z: f32| {
            gl!(app, glUseProgram(program));
            let paint = app.uniform(program, "paint");
            gl!(app, glUniform4f(paint, color[0], color[1], color[2], color[3]));
            let at = app.attribute(program, "at");
            let corners = [x, y, z, right, y + lean, z, x + lean, top, z, right + lean, top, z];
            app.floats(at, 3, &corners);
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            gl!(app, glDepthFunc(LESS));
        };
    gl!(app, glEnable(DEPTH_TEST));
    gl!(app, glDepthFunc(ALWAYS));
    gl!(app, glEnable(BLEND));
    gl!(app, glBlendFunc(ONE, ONE_MINUS_SRC_ALPHA));
    // The first one is in front, so that the others are cut at its edges, between pixels and between groups.
    shape(app, plain, [0.9, 0.1, 0.0, 1.0], [-0.51, -0.42, 0.13, 0.37], 0.2, 0.1);
    shape(app, textured, [1.0; 4], [-0.93, -0.88, 0.71, 0.9], 0.0, 0.5);
    shape(app, plain, [0.0, 0.2, 0.4, 0.5], [-0.7, -0.2, 0.99, 0.6], -0.13, 0.3);
    shape(app, textured, [0.5, 0.5, 0.5, 0.5], [-1.0, -1.0, 1.0, 1.0], 0.0, 0.4);
    shape(app, plain, [0.0, 1.0, 0.0, 1.0], [0.2, -0.95, 0.23, 0.95], 0.0, 0.05);
    gl!(app, glDisable(DEPTH_TEST));
    gl!(app, glDisable(BLEND));
    joined(app, frame)
}

#[test]
fn whole_groups_are_those_of_the_shader() {
    everywhere(32, |app| {
        let short = layers(app, "");
        let long = layers(app, "gl_SampleMask[0] = 15;");
        // Colors of 8 bits are rounded after each step, and the shader rounds only at the end.
        let far =
            short.iter().zip(&long).position(|(a, b)| a.abs_diff(*b) > 2).map(|i| (i / 4 % 64, i / 256));
        assert_eq!(far, None, "{}: the pictures differ first at this pixel", app.name);
        let colors = short.as_chunks::<4>().0.iter().collect::<std::collections::HashSet<_>>().len();
        assert!(colors > 100, "{}: only {colors} colors", app.name);
    });
}
