//! Scenes of version 2.0 with known pictures.

mod common;

use common::words::*;
use common::{BLACK, BLUE, GREEN, RED as R, WHITE, everywhere, on_devices};

const PLAIN: &str =
    "attribute vec4 at; attribute vec4 color; varying vec4 c; void main() { c = color; gl_Position = at; }";
const COLORED: &str = "precision mediump float; varying vec4 c; void main() { gl_FragColor = c; }";
/// A square over the whole window, as a strip.
const SQUARE: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

#[test]
fn a_clear_fills_the_window() {
    everywhere(20, |app| {
        app.clear([1.0, 0.0, 0.0, 1.0]);
        app.expect(0, 0, R);
        app.expect(63, 47, R);
        gl!(app, glEnable(SCISSOR_TEST));
        gl!(app, glScissor(10, 20, 5, 6));
        app.clear([0.0, 0.0, 1.0, 1.0]);
        app.expect(10, 20, BLUE);
        app.expect(14, 25, BLUE);
        app.expect(15, 25, R);
        app.expect(10, 26, R);
        gl!(app, glDisable(SCISSOR_TEST));
        gl!(app, glColorMask(false, true, false, false));
        app.clear([1.0, 1.0, 1.0, 0.0]);
        app.expect(0, 0, [255, 255, 0, 255]);
        app.expect(10, 20, [0, 255, 255, 255]);
    });
}

#[test]
fn a_triangle_lies_where_it_should() {
    everywhere(20, |app| {
        let p = app.program(PLAIN, COLORED);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        // The lower left half, with a color at each corner.
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        app.floats(at, 2, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0]);
        app.floats(color, 3, &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        app.check();
        let near = |a: [u8; 4], i: usize| a[i] > 240 && a[3] == 255;
        assert!(near(app.pixel(0, 0), 0) && near(app.pixel(62, 0), 1) && near(app.pixel(0, 46), 2));
        app.expect(63, 47, BLACK);
        app.expect(40, 40, BLACK);
    });
}

#[test]
fn indices_and_buffers() {
    everywhere(20, |app| {
        let p = app.program(PLAIN, COLORED);
        app.clear([0.0, 0.0, 0.0, 1.0]);
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        let vertices = app.object("glGenBuffers");
        gl!(app, glBindBuffer(ARRAY_BUFFER, vertices));
        // Position as two shorts, then four bytes of color.
        let mut bytes = Vec::new();
        for (x, y, c) in [(-1i16, -1i16, R), (1, -1, R), (-1, 1, GREEN), (1, 1, GREEN), (0, 0, BLUE)] {
            bytes.extend([x.to_le_bytes(), y.to_le_bytes()].concat());
            bytes.extend(c);
        }
        gl!(app, glBufferData(ARRAY_BUFFER, bytes.len(), &bytes[..], STATIC_DRAW));
        gl!(app, glEnableVertexAttribArray(at));
        gl!(app, glEnableVertexAttribArray(color));
        gl!(app, glVertexAttribPointer(at, 2, SHORT, false, 8, 0));
        gl!(app, glVertexAttribPointer(color, 4, UNSIGNED_BYTE, true, 8, 4));
        for (kind, list) in
            [(UNSIGNED_BYTE, vec![9u8, 0, 1, 2, 3]), (UNSIGNED_SHORT, vec![9, 9, 0, 0, 1, 0, 2, 0, 3, 0])]
        {
            app.clear([0.0, 0.0, 0.0, 1.0]);
            let indices = app.object("glGenBuffers");
            gl!(app, glBindBuffer(ELEMENT_ARRAY_BUFFER, indices));
            gl!(app, glBufferData(ELEMENT_ARRAY_BUFFER, list.len(), &list[..], STATIC_DRAW));
            let size = if kind == UNSIGNED_BYTE { 1 } else { 2 };
            gl!(app, glDrawElements(TRIANGLE_STRIP, 4, kind, size));
            let low = app.pixel(32, 1);
            let high = app.pixel(32, 46);
            assert!(low[0] > 240 && high[1] > 240, "{}: {low:?} {high:?}", app.name);
        }
        // Indices from memory, a fan around the middle.
        gl!(app, glBindBuffer(ELEMENT_ARRAY_BUFFER, 0));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawElements(TRIANGLE_FAN, 6, UNSIGNED_SHORT, &[4u16, 0, 1, 3, 2, 0]));
        let middle = app.pixel(32, 24);
        assert!(middle[2] > 230, "{}: {middle:?}", app.name);
        // A change of the buffer between two draws reaches the second one only.
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glEnable(SCISSOR_TEST));
        gl!(app, glScissor(0, 0, 32, 48));
        gl!(app, glDrawElements(TRIANGLE_STRIP, 4, UNSIGNED_SHORT, &[0u16, 1, 2, 3]));
        for i in 0..4 {
            gl!(app, glBufferSubData(ARRAY_BUFFER, i * 8 + 4, 4, &WHITE));
        }
        gl!(app, glScissor(32, 0, 32, 48));
        gl!(app, glDrawElements(TRIANGLE_STRIP, 4, UNSIGNED_SHORT, &[0u16, 1, 2, 3]));
        app.expect(50, 20, WHITE);
        let left = app.pixel(10, 1);
        assert!(left[0] > 240 && left[2] == 0, "{}: {left:?}", app.name);
    });
}

#[test]
fn uniforms_change_between_draws() {
    everywhere(20, |app| {
        let vertex = "attribute vec2 at; uniform mat4 m; uniform vec2 list[2]; void main() { gl_Position = m * vec4(at + list[1], 0, 1); }";
        let fragment = "precision mediump float; uniform vec4 color; uniform bool on; uniform ivec3 i;\n\
            void main() { gl_FragColor = on ? color : vec4(vec3(i) / 255.0, 1); }";
        let p = app.program(vertex, fragment);
        let at = app.attribute(p, "at");
        app.floats(at, 2, &SQUARE);
        let place = |app: &mut common::App, name: &str| app.uniform(p, name);
        let (m, list, color, on, i) =
            (place(app, "m"), place(app, "list[1]"), place(app, "color"), place(app, "on"), place(app, "i"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        // Half as large, and moved to the four corners.
        let half = [0.5f32, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        gl!(app, glUniformMatrix4fv(m, 1, false, &half));
        gl!(app, glUniform1i(on, 7));
        for (x, y, c) in [
            (-1.0f32, -1.0f32, [1.0f32, 0.0, 0.0]),
            (1.0, -1.0, [0.0, 1.0, 0.0]),
            (-1.0, 1.0, [0.0, 0.0, 1.0]),
        ] {
            gl!(app, glUniform2f(list, x, y));
            gl!(app, glUniform4f(color, c[0], c[1], c[2], 1.0));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        }
        gl!(app, glUniform2f(list, 1.0, 1.0));
        gl!(app, glUniform1f(on, 0.0));
        gl!(app, glUniform3i(i, 10, 20, 30));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(10, 10, R);
        app.expect(50, 10, GREEN);
        app.expect(10, 40, BLUE);
        app.expect(50, 40, [10, 20, 30, 255]);
    });
}

fn textured(app: &mut common::App) -> u32 {
    let vertex = "attribute vec2 at; uniform vec2 scale; varying vec2 uv; void main() { uv = (at * 0.5 + 0.5) * scale; gl_Position = vec4(at, 0, 1); }";
    let fragment = "precision mediump float; varying vec2 uv; uniform sampler2D t; void main() { gl_FragColor = texture2D(t, uv); }";
    let p = app.program(vertex, fragment);
    let at = app.attribute(p, "at");
    app.floats(at, 2, &SQUARE);
    let scale = app.uniform(p, "scale");
    gl!(app, glUniform2f(scale, 1.0, 1.0));
    let texture = app.object("glGenTextures");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    p
}

fn filters(app: &mut common::App, small: u32, large: u32) {
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, small as i32));
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, large as i32));
}

#[test]
fn textures_have_their_first_row_below() {
    everywhere(20, |app| {
        let p = textured(app);
        let draw = |app: &mut common::App| {
            app.clear([0.0, 0.0, 0.0, 0.0]);
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        };
        let four = [R, GREEN, BLUE, WHITE].concat();
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 2, 2, 0, RGBA, UNSIGNED_BYTE, &four[..]));
        // The texture wants smaller levels, which it does not have, so it is black.
        draw(app);
        app.expect(10, 10, BLACK);
        filters(app, NEAREST, NEAREST);
        draw(app);
        app.expect(10, 10, R);
        app.expect(50, 10, GREEN);
        app.expect(10, 40, BLUE);
        app.expect(50, 40, WHITE);
        // A part of the texture changes.
        gl!(app, glTexSubImage2D(TEXTURE_2D, 0, 1, 0, 1, 1, RGBA, UNSIGNED_BYTE, &BLUE));
        draw(app);
        app.expect(10, 10, R);
        app.expect(50, 10, BLUE);
        filters(app, LINEAR, LINEAR);
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE as i32));
        draw(app);
        app.expect(31, 40, [123, 123, 255, 255]);
        // Repeated twice, and mirrored.
        filters(app, NEAREST, NEAREST);
        let scale = app.uniform(p, "scale");
        gl!(app, glUniform2f(scale, 2.0, 2.0));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_S, MIRRORED_REPEAT as i32));
        gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE as i32));
        draw(app);
        app.expect(5, 5, R);
        app.expect(60, 5, R);
        app.expect(24, 5, BLUE);
        app.expect(5, 45, BLUE);
    });
}

#[test]
fn small_formats_become_colors() {
    everywhere(20, |app| {
        textured(app);
        filters(app, NEAREST, NEAREST);
        gl!(app, glPixelStorei(0xcf5, 1));
        let cases: [(u32, u32, &[u8], [u8; 4]); 5] = [
            (LUMINANCE, UNSIGNED_BYTE, &[100], [100, 100, 100, 255]),
            (ALPHA, UNSIGNED_BYTE, &[100], [0, 0, 0, 100]),
            (LUMINANCE_ALPHA, UNSIGNED_BYTE, &[100, 50], [100, 100, 100, 50]),
            (RGB, UNSIGNED_BYTE, &[1, 2, 3], [1, 2, 3, 255]),
            (RGB, UNSIGNED_SHORT_5_6_5, &[0xe0, 0x07], GREEN),
        ];
        for (format, ty, texel, wanted) in cases {
            gl!(app, glTexImage2D(TEXTURE_2D, 0, format, 1, 1, 0, format, ty, texel));
            app.clear([0.5, 0.5, 0.5, 0.5]);
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            app.expect(20, 20, wanted);
        }
    });
}

#[test]
fn smaller_levels_are_made() {
    everywhere(20, |app| {
        let p = textured(app);
        // Columns of black and white, each one texel wide.
        let texels: Vec<u8> = (0..64 * 64).flat_map(|i| if i % 2 == 0 { BLACK } else { WHITE }).collect();
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 64, 64, 0, RGBA, UNSIGNED_BYTE, &texels[..]));
        gl!(app, glGenerateMipmap(TEXTURE_2D));
        filters(app, NEAREST_MIPMAP_NEAREST, NEAREST);
        let scale = app.uniform(p, "scale");
        gl!(app, glUniform2f(scale, 4.0, 4.0));
        app.clear([1.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(20, 20, [128, 128, 128, 255]);
        app.expect(41, 33, [128, 128, 128, 255]);
    });
}

#[test]
fn a_buffer_that_changes_now_and_then() {
    everywhere(20, |app| {
        let p = app.program(PLAIN, COLORED);
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(ARRAY_BUFFER, buffer));
        // Some of it never changes. The second size is too large to go to the card again as a whole.
        for size in [64usize, 1 << 20] {
            gl!(app, glBufferData(ARRAY_BUFFER, size, 0, DYNAMIC_DRAW));
            gl!(app, glEnableVertexAttribArray(at));
            gl!(app, glVertexAttribPointer(at, 2, FLOAT, false, 0, 0));
            // Each batch draws one column. The app rests between some of them, for longer than a buffer stays in the stream.
            for (i, rest) in (0..64).map(|i| (i, if i % 16 == 9 { 40 } else { 0 })) {
                let x = |n: i32| n as f32 / 32.0 - 1.0;
                let corners = [x(i), -1.0, x(i + 1), -1.0, x(i), 1.0, x(i + 1), 1.0];
                gl!(app, glBufferSubData(ARRAY_BUFFER, 0, 32, &corners));
                gl!(app, glVertexAttrib4f(color, i as f32 / 255.0, 1.0, 0.0, 1.0));
                for _ in 0..=rest {
                    gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
                    gl!(app, glFlush());
                }
            }
            for i in 0..64 {
                app.expect(i, 20, [i as u8, 255, 0, 255]);
            }
        }
    });
}

#[test]
fn depth_blending_and_culling() {
    everywhere(20, |app| {
        let p = app.program(PLAIN, COLORED);
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        let layer = |app: &mut common::App, z: f32, c: [f32; 4]| {
            let list: Vec<f32> = SQUARE.chunks(2).flat_map(|v| [v[0], v[1], z]).collect();
            app.floats(at, 3, &list);
            gl!(app, glDisableVertexAttribArray(color));
            gl!(app, glVertexAttrib4f(color, c[0], c[1], c[2], c[3]));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        };
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glEnable(DEPTH_TEST));
        layer(app, 0.0, [1.0, 0.0, 0.0, 1.0]);
        layer(app, 0.5, [0.0, 1.0, 0.0, 1.0]);
        app.expect(20, 20, R);
        layer(app, -0.5, [0.0, 0.0, 1.0, 1.0]);
        app.expect(20, 20, BLUE);
        gl!(app, glDisable(DEPTH_TEST));
        gl!(app, glEnable(BLEND));
        gl!(app, glBlendFunc(SRC_ALPHA, ONE_MINUS_SRC_ALPHA));
        layer(app, 0.0, [1.0, 0.0, 0.0, 0.5]);
        app.expect(20, 20, [128, 0, 128, 191]);
        gl!(app, glDisable(BLEND));
        // The strip goes against the clock, so it is the front.
        gl!(app, glEnable(CULL_FACE));
        layer(app, 0.0, [0.0, 1.0, 0.0, 1.0]);
        app.expect(20, 20, GREEN);
        gl!(app, glFrontFace(CW));
        layer(app, 0.0, [1.0, 1.0, 1.0, 1.0]);
        app.expect(20, 20, GREEN);
        gl!(app, glCullFace(FRONT));
        layer(app, 0.0, [1.0, 1.0, 1.0, 1.0]);
        app.expect(20, 20, WHITE);
    });
}

#[test]
fn a_clear_counts_before_the_first_test() {
    // A graphics card has no memory for the depth and the stencil until a draw looks at them.
    everywhere(20, |app| {
        let p = app.program(PLAIN, COLORED);
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        let layer = |app: &mut common::App, z: f32, c: [f32; 4]| {
            let list: Vec<f32> = SQUARE.chunks(2).flat_map(|v| [v[0], v[1], z]).collect();
            app.floats(at, 3, &list);
            gl!(app, glDisableVertexAttribArray(color));
            gl!(app, glVertexAttrib4f(color, c[0], c[1], c[2], c[3]));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        };
        gl!(app, glClearDepthf(1.0f32));
        gl!(app, glClearStencil(9));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glClearDepthf(0.5f32));
        gl!(app, glClear(DEPTH_BUFFER_BIT));
        gl!(app, glClearStencil(3));
        gl!(app, glClear(STENCIL_BUFFER_BIT));
        // This one is in the same pass as the next, but looks at nothing.
        layer(app, 0.9, [1.0, 0.0, 0.0, 1.0]);
        gl!(app, glEnable(DEPTH_TEST));
        layer(app, 0.5, [0.0, 1.0, 0.0, 1.0]);
        app.expect(20, 20, R);
        layer(app, -0.5, [0.0, 0.0, 1.0, 1.0]);
        app.expect(20, 20, BLUE);
        gl!(app, glDisable(DEPTH_TEST));
        gl!(app, glEnable(STENCIL_TEST));
        gl!(app, glStencilFunc(EQUAL, 9, 255));
        layer(app, 0.0, [1.0, 0.0, 0.0, 1.0]);
        app.expect(20, 20, BLUE);
        gl!(app, glStencilFunc(EQUAL, 3, 255));
        layer(app, 0.0, [0.0, 1.0, 0.0, 1.0]);
        app.expect(20, 20, GREEN);
    });
}

#[test]
fn the_stencil_keeps_pixels() {
    everywhere(20, |app| {
        let p = app.program(PLAIN, COLORED);
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glEnable(STENCIL_TEST));
        gl!(app, glStencilFunc(ALWAYS, 5, 255));
        gl!(app, glStencilOp(KEEP, KEEP, REPLACE));
        gl!(app, glVertexAttrib4f(color, 1.0, 0.0, 0.0, 1.0));
        app.floats(at, 2, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        gl!(app, glStencilFunc(EQUAL, 5, 255));
        gl!(app, glVertexAttrib4f(color, 0.0, 1.0, 0.0, 1.0));
        app.floats(at, 2, &SQUARE);
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(5, 5, GREEN);
        app.expect(60, 44, BLACK);
    });
}

#[test]
fn points_are_squares_with_coordinates() {
    everywhere(20, |app| {
        let vertex = "attribute vec4 at; attribute vec4 color; varying vec4 c; void main() { c = color; gl_Position = at; gl_PointSize = 10.0; }";
        let fragment = "precision mediump float; varying vec4 c; void main() { gl_FragColor = vec4(gl_PointCoord, c.b, 1); }";
        let p = app.program(vertex, fragment);
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        app.floats(at, 2, &[9.0, 9.0, 0.0, 0.0, -0.5, -0.5]);
        let colors = [[0.0f32; 4], [0.0, 0.0, 1.0, 1.0], [0.0; 4]].concat();
        app.floats(color, 4, &colors);
        gl!(app, glDrawElements(POINTS, 2, UNSIGNED_BYTE, &[1u8, 2]));
        // The middle is at 32, 24, and the upper side has the coordinate 0.
        let (left_top, right_low) = (app.pixel(27, 28), app.pixel(36, 19));
        assert!(left_top[0] < 25 && left_top[1] < 25 && left_top[2] == 255, "{}: {left_top:?}", app.name);
        assert!(right_low[0] > 230 && right_low[1] > 230, "{}: {right_low:?}", app.name);
        app.expect(26, 24, BLACK);
        app.expect(37, 24, BLACK);
        assert_eq!(app.pixel(16, 12)[2], 0);
        assert!(app.pixel(16, 12)[0] > 100);
    });
}

#[test]
fn lines_are_one_pixel_wide() {
    // Browsers choose which pixels a line has.
    on_devices(20, |app| {
        let p = app.program(PLAIN, COLORED);
        let (at, color) = (app.attribute(p, "at"), app.attribute(p, "color"));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glVertexAttrib4f(color, 1.0, 1.0, 1.0, 1.0));
        // A box whose lines go through the middles of pixels.
        let (x, y) = (20.5 / 32.0 - 1.0, 10.5 / 24.0 - 1.0);
        let corners = [x, y, -x, y, -x, -y, x, -y];
        app.floats(at, 2, &corners);
        gl!(app, glDrawArrays(LINE_LOOP, 0, 4));
        app.expect(30, 10, WHITE);
        app.expect(20, 24, WHITE);
        app.expect(30, 11, BLACK);
        app.expect(30, 9, BLACK);
        app.expect(43, 24, WHITE);
        app.expect(30, 24, BLACK);
    });
}

#[test]
fn the_last_vertex_ends_before_its_stride() {
    everywhere(20, |app| {
        let vertex = "attribute vec4 at; void main() { gl_Position = at; }";
        let p = app.program(vertex, "precision mediump float; void main() { gl_FragColor = vec4(1); }");
        let at = app.attribute(p, "at");
        app.clear([0.0, 0.0, 0.0, 1.0]);
        // Three numbers for each vertex, and five that nobody needs. They are missing behind the last one.
        let corners = [[-1.0f32, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]];
        let mut list = corners.map(|[x, y]| [x, y, 0.0, 9.0, 9.0, 9.0, 9.0, 9.0]).concat();
        list.truncate(3 * 8 + 3);
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(ARRAY_BUFFER, buffer));
        gl!(app, glBufferData(ARRAY_BUFFER, list.len() * 4, &list[..], STATIC_DRAW));
        gl!(app, glEnableVertexAttribArray(at));
        gl!(app, glVertexAttribPointer(at, 3, FLOAT, false, 32, 0u32));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(2, 2, WHITE);
        app.expect(61, 45, WHITE);
        app.expect(2, 45, WHITE);
    });
}

#[test]
fn a_framebuffer_object_is_a_texture() {
    everywhere(20, |app| {
        let p = textured(app);
        filters(app, NEAREST, NEAREST);
        gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 16, 16, 0, RGBA, UNSIGNED_BYTE, 0));
        let mut texture = [0i32];
        gl!(app, glGetIntegerv(0x8069, &mut texture));
        let frame = app.object("glGenFramebuffers");
        gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
        gl!(app, glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture[0], 0));
        let depth = app.object("glGenRenderbuffers");
        gl!(app, glBindRenderbuffer(RENDERBUFFER, depth));
        gl!(app, glRenderbufferStorage(RENDERBUFFER, DEPTH_COMPONENT16, 16, 16));
        gl!(app, glFramebufferRenderbuffer(FRAMEBUFFER, DEPTH_ATTACHMENT, RENDERBUFFER, depth));
        assert_eq!(gl!(app, glCheckFramebufferStatus(FRAMEBUFFER)) as u32, FRAMEBUFFER_COMPLETE);
        gl!(app, glViewport(0, 0, 16, 16));
        app.clear([0.0, 0.0, 1.0, 1.0]);
        // The lower half turns green.
        gl!(app, glEnable(SCISSOR_TEST));
        gl!(app, glScissor(0, 0, 16, 8));
        app.clear([0.0, 1.0, 0.0, 1.0]);
        gl!(app, glDisable(SCISSOR_TEST));
        app.expect(3, 3, GREEN);
        app.expect(3, 12, BLUE);
        gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
        gl!(app, glViewport(0, 0, 64, 48));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glUseProgram(p));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(30, 10, GREEN);
        app.expect(30, 40, BLUE);
        // Pixels of the window go into a texture.
        let copy = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_2D, copy));
        filters(app, NEAREST, NEAREST);
        gl!(app, glCopyTexImage2D(TEXTURE_2D, 0, RGB, 0, 16, 16, 16, 0));
        gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        app.expect(30, 10, GREEN);
        app.expect(30, 40, BLUE);
    });
}

#[test]
fn a_cube_has_six_sides() {
    everywhere(20, |app| {
        let vertex =
            "attribute vec2 at; varying vec2 uv; void main() { uv = at; gl_Position = vec4(at, 0, 1); }";
        let fragment = "precision mediump float; varying vec2 uv; uniform samplerCube t; uniform vec3 way; void main() { gl_FragColor = textureCube(t, way); }";
        let p = app.program(vertex, fragment);
        let at = app.attribute(p, "at");
        app.floats(at, 2, &SQUARE);
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_CUBE_MAP, texture));
        gl!(app, glTexParameteri(TEXTURE_CUBE_MAP, TEXTURE_MIN_FILTER, NEAREST as i32));
        gl!(app, glTexParameteri(TEXTURE_CUBE_MAP, TEXTURE_MAG_FILTER, NEAREST as i32));
        let sides = [R, GREEN, BLUE, WHITE, [1, 2, 3, 255], [9, 8, 7, 255]];
        for (i, side) in sides.iter().enumerate() {
            let target = TEXTURE_CUBE_MAP_POSITIVE_X + i as u32;
            gl!(app, glTexImage2D(target, 0, RGBA, 1, 1, 0, RGBA, UNSIGNED_BYTE, side));
        }
        let way = app.uniform(p, "way");
        for (i, side) in sides.iter().enumerate() {
            let mut v = [0.1f32; 3];
            v[i / 2] = if i % 2 == 0 { 1.0 } else { -1.0 };
            gl!(app, glUniform3fv(way, 1, &v));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
            app.expect(30, 30, *side);
        }
    });
}

#[test]
fn wrong_calls_are_errors() {
    // A page has version 3.0, where some of these calls are right.
    on_devices(20, |app| {
        let mut wrong = |name: &str, args: &[u64], error: u32| {
            app.call(name, args);
            assert_eq!(app.take_error(), error, "{name} {args:?}");
            app.take_notes();
        };
        wrong("glEnable", &[0], 0x500);
        wrong("glEnable", &[u64::from(PRIMITIVE_RESTART_FIXED_INDEX)], 0x500);
        wrong("glDrawArrays", &[99, 0, 3], 0x500);
        wrong("glDrawArrays", &[4, 0, u64::MAX], 0x501);
        wrong("glViewport", &[0, 0, u64::MAX, 1], 0x501);
        wrong("glUseProgram", &[77], 0x501);
        wrong("glBindTexture", &[u64::from(TEXTURE_3D), 1], 0x500);
        wrong("glClear", &[1], 0x501);
        wrong("glTexParameteri", &[u64::from(TEXTURE_2D), u64::from(TEXTURE_MIN_FILTER), 5], 0x500);
        wrong("glLineWidth", &[0], 0x501);
        wrong("glUniform1f", &[0, 0], 0x502);
    });
}

#[test]
fn lines_can_be_wide() {
    // Browsers have no wide lines.
    on_devices(20, |app| {
        let vertex = "attribute vec4 at; varying float part; void main() { part = at.z; gl_Position = vec4(at.xy, 0, 1); }";
        let fragment = "precision mediump float; varying float part; void main() { gl_FragColor = vec4(part, 1.0, 0.0, 1.0); }";
        let p = app.program(vertex, fragment);
        let at = app.attribute(p, "at");
        // One along the middle of the window from left to right, and one up the middle that leaves it at both ends.
        app.floats(
            at,
            4,
            &[-1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, -3.0, 1.0, 0.0, 0.0, 3.0, 1.0, 0.0],
        );
        app.clear([0.0, 0.0, 0.0, 1.0]);
        let mut range = [0.0f32; 2];
        gl!(app, glGetFloatv(0x846e, &mut range));
        assert!(range[0] == 1.0 && range[1] >= 8.0);
        gl!(app, glLineWidth(6.0f32));
        gl!(app, glDrawArrays(LINES, 0, 4));
        for (y, there) in [(20, false), (21, true), (26, true), (27, false)] {
            app.expect(16, y, if there { [66, 255, 0, 255] } else { BLACK });
        }
        for (x, there) in [(28, false), (29, true), (34, true), (35, false)] {
            app.expect(x, 45, if there { [255, 255, 0, 255] } else { BLACK });
            app.expect(x, 1, if there { [255, 255, 0, 255] } else { BLACK });
        }
        gl!(app, glLineWidth(1.0f32));
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(LINES, 0, 2));
        let rows = (0..48).filter(|y| app.pixel(16, *y)[1] != 0).count();
        assert_eq!(rows, 1, "{}", app.name);
    });
}

#[test]
fn a_blend_uses_the_constant_color_and_its_alpha() {
    const CONSTANT_COLOR: u32 = 0x8001;
    const ONE_MINUS_CONSTANT_ALPHA: u32 = 0x8004;
    // WebGL refuses the constant color and its alpha in one blend.
    on_devices(20, |app| {
        let vertex = "attribute vec4 at; void main() { gl_Position = at; }";
        let fragment = "precision mediump float; void main() { gl_FragColor = vec4(2.0, 1.0, 1.0, 1.0); }";
        let p = app.program(vertex, fragment);
        let at = app.attribute(p, "at");
        app.floats(at, 2, &[-1.0, -3.0, -1.0, 1.0, 3.0, 1.0]);
        gl!(app, glEnable(BLEND));
        gl!(app, glBlendColor(0.2f32, 0.4f32, 0.6f32, 0.8f32));
        for (source, target, wanted) in [
            (CONSTANT_COLOR, ONE_MINUS_CONSTANT_ALPHA, [77, 128, 179, 255]),
            (ONE_MINUS_CONSTANT_ALPHA, CONSTANT_COLOR, [77, 102, 128, 255]),
        ] {
            app.clear([0.5, 0.5, 0.5, 1.0]);
            gl!(app, glBlendFunc(source, target));
            gl!(app, glDrawArrays(TRIANGLES, 0, 3));
            app.expect(20, 20, wanted);
        }
    });
}

#[test]
fn a_structure_of_samplers_goes_to_a_function() {
    everywhere(20, |app| {
        let vertex = "attribute vec4 at; void main() { gl_Position = at; }";
        let fragment = "precision mediump float; struct S { sampler2D map; }; struct T { float scale; S own[2]; };\n\
            uniform S s; uniform T t; vec4 read(S s) { return texture2D(s.map, vec2(0.5)); }\n\
            vec4 second(T t) { return read(t.own[1]) * t.scale; }\n\
            void main() { gl_FragColor = read(s) + second(t); }";
        let p = app.program(vertex, fragment);
        for (unit, (name, color)) in [("s.map", R), ("t.own[1].map", BLUE)].into_iter().enumerate() {
            let texture = app.object("glGenTextures");
            gl!(app, glActiveTexture(TEXTURE0 + unit as u32));
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST));
            gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 1, 1, 0, RGBA, UNSIGNED_BYTE, &color));
            let place = app.uniform(p, name);
            gl!(app, glUniform1i(place, unit as i32));
        }
        let scale = app.uniform(p, "t.scale");
        gl!(app, glUniform1f(scale, 0.5f32));
        let at = app.attribute(p, "at");
        app.floats(at, 2, &[-1.0, -3.0, -1.0, 1.0, 3.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        app.expect(20, 20, [255, 0, 128, 255]);
    });
}

#[test]
fn parts_of_a_cube_can_be_copied_from_the_screen() {
    everywhere(20, |app| {
        app.clear([1.0, 0.0, 0.0, 1.0]);
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_CUBE_MAP, texture));
        // The last side comes first, and the others are not there yet.
        for side in (0..6u32).rev() {
            let place = TEXTURE_CUBE_MAP_POSITIVE_X + side;
            gl!(app, glCopyTexImage2D(place, 0, ALPHA, 0, 0, 8, 8, 0));
        }
        app.check();
        gl!(app, glTexParameteri(TEXTURE_CUBE_MAP, TEXTURE_MIN_FILTER, NEAREST));
        let vertex = "attribute vec4 at; void main() { gl_Position = at; }";
        let fragment = "precision mediump float; uniform samplerCube map;\n\
            void main() { gl_FragColor = vec4(textureCube(map, vec3(0.1, -1.0, 0.1)).aa, 0.0, 1.0); }";
        let p = app.program(vertex, fragment);
        let at = app.attribute(p, "at");
        app.floats(at, 2, &[-1.0, -3.0, -1.0, 1.0, 3.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        app.expect(20, 20, [255, 255, 0, 255]);
    });
}

#[test]
fn a_cube_takes_its_levels_side_by_side() {
    everywhere(30, |app| {
        let texture = app.object("glGenTextures");
        gl!(app, glBindTexture(TEXTURE_CUBE_MAP, texture));
        gl!(app, glTexParameteri(TEXTURE_CUBE_MAP, TEXTURE_MIN_FILTER, NEAREST_MIPMAP_NEAREST));
        gl!(app, glTexParameteri(TEXTURE_CUBE_MAP, TEXTURE_MAG_FILTER, NEAREST));
        // Every level is copied from the window for all sides, and the second side is the first one.
        for (level, blue) in (0..3).zip([0.0f32, 0.4, 0.8]) {
            for side in [1u32, 0, 3, 2, 5, 4] {
                app.clear([side as f32 / 5.0, 1.0, blue, 1.0]);
                let (target, size) = (TEXTURE_CUBE_MAP_POSITIVE_X + side, 4 >> level);
                gl!(app, glCopyTexImage2D(target, level, RGBA, 3, 5, size, size, 0));
            }
        }
        let vertex = "#version 300 es\nin vec2 at; void main() { gl_Position = vec4(at, 0, 1); }";
        let fragment = "#version 300 es\nprecision mediump float; uniform samplerCube t; uniform vec3 to; out vec4 color;\n\
            void main() { color = textureLod(t, to, floor(gl_FragCoord.x / 16.0)); }";
        let p = app.program(vertex, fragment);
        let (at, to) = (app.attribute(p, "at"), app.uniform(p, "to"));
        app.floats(at, 2, &[-1.0, -1.0, 3.0, -1.0, -1.0, 3.0]);
        let sides = [
            [1.0f32, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
        ];
        for (side, [x, y, z]) in (0u8..).zip(sides) {
            gl!(app, glUniform3f(to, x, y, z));
            gl!(app, glDrawArrays(TRIANGLES, 0, 3));
            app.check();
            for (x, blue) in [(8, 0), (24, 102), (40, 204)] {
                app.expect(x, 20, [side * 51, 255, blue, 255]);
            }
        }
    });
}
