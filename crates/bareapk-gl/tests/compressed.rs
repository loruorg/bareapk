//! Compares our decoders of compressed textures with those of the graphics card.

mod common;

use std::sync::Arc;

use bareapk_gl::device::Device;
use bareapk_gl::soft::{self, Settings};
use common::App;
use common::words::*;

/// The number of a format, the pixels of a block, its bytes, and how far the results may lie from each other. The cards of
/// different makers round the colors of S3TC in their own way.
type Case = (u32, (u32, u32), usize, u8);

const ETC: [Case; 7] = [
    (0x9270, (4, 4), 8, 1),
    (0x9271, (4, 4), 8, 1),
    (0x9272, (4, 4), 16, 1),
    (0x9273, (4, 4), 16, 1),
    (0x9274, (4, 4), 8, 1),
    (0x9276, (4, 4), 8, 1),
    (0x9278, (4, 4), 16, 1),
];
const S3TC: [Case; 3] = [(0x83f1, (4, 4), 8, 6), (0x83f2, (4, 4), 16, 6), (0x83f3, (4, 4), 16, 6)];
const ASTC: [(u32, u32); 14] = [
    (4, 4),
    (5, 4),
    (5, 5),
    (6, 5),
    (6, 6),
    (8, 5),
    (8, 6),
    (8, 8),
    (10, 5),
    (10, 6),
    (10, 8),
    (10, 10),
    (12, 10),
    (12, 12),
];
const SIZE: (u32, u32) = (120, 120);
const SQUARE: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

/// Bytes without any order, the same each time.
fn noise(count: usize, mut seed: u64) -> Vec<u8> {
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 32) as u8
    };
    (0..count).map(|_| next()).collect()
}

/// Draws a texture so that each pixel is a texel.
fn draw(app: &mut App, (format, block, bytes, _): Case) -> Vec<u8> {
    let vertex = "#version 300 es\nin vec2 at; out vec2 uv; void main() { uv = at * 0.5 + 0.5; gl_Position = vec4(at, 0, 1); }";
    // Some formats have numbers below zero.
    let fragment = "#version 300 es\nprecision highp float; in vec2 uv; out vec4 color; uniform sampler2D t;\n\
        void main() { color = texture(t, uv) * 0.5 + 0.5; }";
    let program = app.program(vertex, fragment);
    let at = app.attribute(program, "at");
    app.floats(at, 2, &SQUARE);
    let texture = app.object("glGenTextures");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as i32));
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as i32));
    let (w, h) = SIZE;
    let data = noise((w.div_ceil(block.0) * h.div_ceil(block.1)) as usize * bytes, u64::from(format));
    gl!(app, glCompressedTexImage2D(TEXTURE_2D, 0, format, w, h, 0, data.len(), &data[..]));
    app.check();
    gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
    app.pixels()
}

#[test]
fn decoders_agree_with_the_card() {
    let astc = ASTC.iter().enumerate().map(|(i, block)| (0x93b0 + i as u32, *block, 16, 2));
    let all: Vec<Case> = ETC.into_iter().chain(S3TC).chain(astc).collect();
    let Some(card) = common::card() else {
        return eprintln!("no graphics card, so there is nothing to compare with");
    };
    let own: Arc<dyn Device> = Arc::new(soft::open(Settings { threads: Some(1), ..Settings::default() }));
    let (mut wrong, mut known) = (Vec::new(), 0);
    for case in all {
        let mut own = App::new(own.clone(), 30, SIZE.0, SIZE.1);
        let mut other = App::new(Arc::new(card.clone()), 30, SIZE.0, SIZE.1);
        let (a, b) = (draw(&mut own, case), draw(&mut other, case));
        known += 1;
        let far = a.iter().zip(&b).filter(|(a, b)| a.abs_diff(**b) > case.3).count();
        if far > 0 {
            let i = a.iter().zip(&b).position(|(a, b)| a.abs_diff(*b) > case.3).unwrap_or(0) / 4;
            let (x, y) = (i as u32 % SIZE.0, i as u32 / SIZE.0);
            let (a, b) = (&a[i * 4..][..4], &b[i * 4..][..4]);
            wrong.push(format!("{:#x} {:?}: {far} numbers, at {x},{y} {a:?} is {b:?}", case.0, case.1));
        }
    }
    eprintln!("{known} formats on {}", card.name());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
