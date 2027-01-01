//! Buffers and textures of any length, with changes at any place. Cards take most things in steps of 4 or 8 bytes, and apps do
//! not.

mod common;

use common::words::*;
use common::{App, everywhere};

const HEAD: &str = "#version 300 es\nprecision highp float; precision highp int;\n";
const R8: u32 = 0x8229;
const UNPACK_ALIGNMENT: u32 = 0x0cf5;
const MAP_WRITE_BIT: u32 = 2;
/// The window of the tests.
const WIDTH: usize = 64;

/// Where the red numbers of a row are not 0.
fn columns(app: &mut App, y: i32) -> Vec<usize> {
    let red = reds(app, y);
    (0..WIDTH).filter(|x| red[*x] != 0).collect()
}

fn reds(app: &mut App, y: i32) -> Vec<u8> {
    let mut row = [0u8; WIDTH * 4];
    gl!(app, glReadPixels(0, y, WIDTH as i32, 1, RGBA, UNSIGNED_BYTE, &mut row));
    app.check();
    row.iter().step_by(4).copied().collect()
}

/// Changes some bytes of a buffer in one of two ways.
fn change(app: &mut App, target: u32, start: usize, bytes: &[u8], maps: bool) {
    if !maps {
        gl!(app, glBufferSubData(target, start as i32, bytes.len() as i32, bytes));
        return;
    }
    let at = gl!(app, glMapBufferRange(target, start as i32, bytes.len() as i32, MAP_WRITE_BIT));
    assert_ne!(at, 0, "{}", app.name);
    // SAFETY: the range has as many bytes, and it is mapped until the next call.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as usize as *mut u8, bytes.len()) };
    assert_eq!(gl!(app, glUnmapBuffer(target)), 1);
}

/// The columns of row 24 in which a strip lies. Vertex `v` is at column `4 * v`, above the window if `v` is even, or below it.
fn strip(list: &[usize]) -> Vec<usize> {
    let share = 24.5 / 48.0;
    let mut covered = [false; WIDTH];
    for triangle in list.windows(3) {
        let ends: Vec<f32> = [(0, 1), (1, 2), (2, 0)]
            .into_iter()
            .map(|(a, b)| (triangle[a], triangle[b]))
            .filter(|(a, b)| a % 2 != b % 2)
            .map(|(a, b)| if a % 2 == 0 { (a, b) } else { (b, a) })
            .map(|(above, below)| 4.0 * (below as f32 + (above as f32 - below as f32) * share))
            .collect();
        let [a, b] = ends[..] else { continue };
        for (x, covered) in covered.iter_mut().enumerate() {
            *covered |= (a.min(b)..a.max(b)).contains(&(x as f32 + 0.5));
        }
    }
    (0..WIDTH).filter(|x| covered[*x]).collect()
}

#[test]
fn each_index_is_there() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nvoid main() {\n\
            gl_Position = vec4(float(gl_VertexID) / 8.0 - 1.0, 1 - (gl_VertexID & 1) * 2, 0, 1); }";
        app.program(vertex, &format!("{HEAD}out vec4 color; void main() {{ color = vec4(1); }}"));
        for (kind, size) in [(UNSIGNED_BYTE, 1), (UNSIGNED_SHORT, 2)] {
            let bytes = |list: &[usize]| -> Vec<u8> {
                list.iter().flat_map(|i| (*i as u16).to_le_bytes().into_iter().take(size)).collect()
            };
            for count in 3..=9 {
                let buffer = app.object("glGenBuffers");
                gl!(app, glBindBuffer(ELEMENT_ARRAY_BUFFER, buffer));
                let mut list: Vec<usize> = (0..count).collect();
                let all = bytes(&list);
                gl!(app, glBufferData(ELEMENT_ARRAY_BUFFER, all.len() as i32, &all[..], STATIC_DRAW));
                let show = |app: &mut App, first: usize| {
                    app.clear([0.0, 0.0, 0.0, 1.0]);
                    let place = (first * size) as i32;
                    gl!(app, glDrawElements(TRIANGLE_STRIP, (count - first) as i32, kind, place));
                };
                // The first time, after two changes of each index, and without the first ones.
                for turn in 0..=2 * count {
                    if turn > 0 {
                        let i = (turn - 1) / 2;
                        list[i] += 2;
                        change(app, ELEMENT_ARRAY_BUFFER, i * size, &bytes(&list[i..=i]), turn % 2 == 0);
                    }
                    let first = turn % (count - 2);
                    show(app, first);
                    let wanted = strip(&list[first..]);
                    assert_eq!(columns(app, 24), wanted, "{}: {count} of {size}, {turn}", app.name);
                }
                // A buffer that rests for some frames can get another place.
                for _ in 0..if count == 3 { 32 } else { 0 } {
                    show(app, 0);
                    gl!(app, glFlush());
                }
                show(app, 0);
                assert_eq!(columns(app, 24), strip(&list), "{}: {count} of {size}", app.name);
                gl!(app, glDeleteBuffers(1, &[buffer]));
            }
        }
    });
}

#[test]
fn the_last_vertex_is_whole() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nin vec3 at; flat out float level; void main() { gl_PointSize = 1.0;\n\
            level = at.z; gl_Position = vec4((at.x * 255.0 + 0.5) / 32.0 - 1.0, 0.01, 0, 1); }";
        let fragment = format!(
            "{HEAD}flat in float level; out vec4 color; void main() {{ color = vec4(level, 0, 0, 1); }}"
        );
        let program = app.program(vertex, &fragment);
        let at = app.attribute(program, "at");
        gl!(app, glEnableVertexAttribArray(at));
        for count in 1..=9usize {
            // Three bytes for each vertex, and one between two of them. Behind the last one is nothing.
            let all: Vec<u8> = (0..count).flat_map(|i| [3 * i as u8 + 1, 0, 200 + i as u8, 0]).collect();
            let all = &all[..count * 4 - 1];
            let buffer = app.object("glGenBuffers");
            gl!(app, glBindBuffer(ARRAY_BUFFER, buffer));
            gl!(app, glBufferData(ARRAY_BUFFER, all.len() as i32, all, STATIC_DRAW));
            gl!(app, glVertexAttribPointer(at, 3, UNSIGNED_BYTE, true, 4, 0));
            app.clear([0.0, 0.0, 0.0, 1.0]);
            gl!(app, glDrawArrays(POINTS, 0, count as i32));
            let red = reds(app, 24);
            let got: Vec<u8> = (0..count).map(|i| red[3 * i + 1]).collect();
            let wanted: Vec<u8> = (0..count).map(|i| 200 + i as u8).collect();
            assert_eq!(got, wanted, "{}: {count}", app.name);
            gl!(app, glDeleteBuffers(1, &[buffer]));
        }
    });
}

#[test]
fn uniforms_change_at_any_byte() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nvoid main() {\n\
            gl_Position = vec4(vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0, 0, 1); }";
        let fragment = format!(
            "{HEAD}layout(std140) uniform Block {{ uvec4 words[2]; }}; out vec4 color; void main() {{\n\
             int i = int(gl_FragCoord.x); uint word = i < 32 ? words[i / 16][i / 4 & 3] : 0u;\n\
             color = vec4(float(word >> (8 * (i & 3)) & 255u) / 255.0, 0, 0, 1); }}"
        );
        app.program(vertex, &fragment);
        let buffer = app.object("glGenBuffers");
        gl!(app, glBindBuffer(UNIFORM_BUFFER, buffer));
        gl!(app, glBufferData(UNIFORM_BUFFER, 35, &[7u8; 35], STATIC_DRAW));
        gl!(app, glBindBufferBase(UNIFORM_BUFFER, 0, buffer));
        let mut wanted = [7u8; 32];
        for (turn, (start, len)) in (0..9).flat_map(|s| (1..=9).map(move |l| (s, l))).enumerate() {
            let bytes: Vec<u8> = (0..len).map(|i| (turn * 9 + i) as u8 | 1).collect();
            change(app, UNIFORM_BUFFER, start, &bytes, turn % 2 == 1);
            wanted[start..start + len].copy_from_slice(&bytes);
            gl!(app, glDrawArrays(TRIANGLES, 0, 3));
            assert_eq!(reds(app, 24)[..32], wanted, "{}: {len} from {start}", app.name);
        }
    });
}

#[test]
fn textures_have_any_width() {
    everywhere(30, |app| {
        let vertex = "#version 300 es\nvoid main() {\n\
            gl_Position = vec4(vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0, 0, 1); }";
        let fragment = format!(
            "{HEAD}uniform sampler2D map; out vec4 color; void main() {{ ivec2 p = ivec2(gl_FragCoord.xy);\n\
             color = all(lessThan(p, textureSize(map, 0))) ? vec4(texelFetch(map, p, 0).r, 0, 0, 1) : vec4(0); }}"
        );
        app.program(vertex, &fragment);
        gl!(app, glPixelStorei(UNPACK_ALIGNMENT, 1));
        for width in 1..=9usize {
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST));
            let mut rows: Vec<u8> = (0..width * 3).map(|i| 20 + i as u8).collect();
            let (w, all) = (width as i32, &rows[..]);
            gl!(app, glTexImage2D(TEXTURE_2D, 0, R8, w, 3, 0, RED, UNSIGNED_BYTE, all));
            // A draw lies between both, so the second one is a change of a picture that the card knows.
            for turn in 0..2 {
                if turn == 1 {
                    let first = width / 2;
                    let new: Vec<u8> = (0..width - first).map(|i| 100 + i as u8).collect();
                    let (x, w) = (first as i32, new.len() as i32);
                    gl!(app, glTexSubImage2D(TEXTURE_2D, 0, x, 1, w, 1, RED, UNSIGNED_BYTE, &new[..]));
                    rows[width + first..width * 2].copy_from_slice(&new);
                }
                gl!(app, glDrawArrays(TRIANGLES, 0, 3));
                for (y, row) in rows.chunks(width).enumerate() {
                    assert_eq!(reds(app, y as i32)[..width], *row, "{}: {width}, row {y}", app.name);
                }
            }
            gl!(app, glDeleteTextures(1, &[texture]));
        }
    });
}
