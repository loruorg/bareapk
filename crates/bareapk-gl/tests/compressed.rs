//! Compares our decoders of compressed textures with those of the graphics card.

mod common;

use std::sync::Arc;

use bareapk_gl::auto::Auto;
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
/// The same kinds of blocks with the curve of sRGB.
const CURVED: [Case; 6] = [
    (0x9275, (4, 4), 8, 2),
    (0x9277, (4, 4), 8, 2),
    (0x9279, (4, 4), 16, 2),
    (0x93d0, (4, 4), 16, 3),
    (0x93d3, (6, 5), 16, 3),
    (0x93dd, (12, 12), 16, 3),
];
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
/// All blocks fill the first one.
const SIZES: [(u32, u32); 3] = [(120, 120), (30, 21), (7, 62)];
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

/// An app that shows a texture so that each pixel is a texel.
fn viewer(device: Arc<dyn Device>, (width, height): (u32, u32)) -> App {
    let mut app = App::new(device, 30, width, height);
    let vertex = "#version 300 es\nin vec2 at; out vec2 uv; void main() { uv = at * 0.5 + 0.5; gl_Position = vec4(at, 0, 1); }";
    // Some formats have numbers below zero.
    let fragment = "#version 300 es\nprecision highp float; in vec2 uv; out vec4 color; uniform sampler2D t;\n\
        void main() { color = texture(t, uv) * 0.5 + 0.5; }";
    let program = app.program(vertex, fragment);
    let at = app.attribute(program, "at");
    app.floats(at, 2, &SQUARE);
    app
}

fn upload(app: &mut App, (format, block, bytes, _): Case) -> u32 {
    let texture = app.object("glGenTextures");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as i32));
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as i32));
    let (w, h) = app.size;
    let data = noise((w.div_ceil(block.0) * h.div_ceil(block.1)) as usize * bytes, u64::from(format));
    gl!(app, glCompressedTexImage2D(TEXTURE_2D, 0, format, w, h, 0, data.len(), &data[..]));
    app.check();
    texture
}

fn show(app: &mut App) -> Vec<u8> {
    gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
    app.pixels()
}

/// What is different, if numbers lie too far from each other.
fn difference(case: Case, size: (u32, u32), own: &[u8], other: &[u8]) -> Option<String> {
    let is_far = |(a, b): (&u8, &u8)| a.abs_diff(*b) > case.3;
    let far = own.iter().zip(other).filter(|p| is_far(*p)).count();
    let i = own.iter().zip(other).position(is_far)? / 4;
    let (x, y) = (i as u32 % size.0, i as u32 / size.0);
    let (a, b) = (&own[i * 4..][..4], &other[i * 4..][..4]);
    Some(format!("{:#x} {:?} in {size:?}: {far} numbers, at {x},{y} {a:?} is {b:?}", case.0, case.1))
}

fn cases() -> Vec<Case> {
    let astc = ASTC.iter().enumerate().map(|(i, block)| (0x93b0 + i as u32, *block, 16, 2));
    ETC.into_iter().chain(S3TC).chain(CURVED).chain(astc).collect()
}

fn processor() -> Arc<dyn Device> {
    Arc::new(soft::open(Settings { threads: Some(1), ..Settings::default() }))
}

#[test]
fn decoders_agree_with_the_card() {
    let Some(card) = common::card() else {
        return eprintln!("no graphics card, so there is nothing to compare with");
    };
    let (own, mut wrong) = (processor(), Vec::new());
    for size in SIZES {
        for case in cases() {
            let [a, b] = [own.clone(), Arc::new(card.clone())].map(|device| {
                let mut app = viewer(device, size);
                upload(&mut app, case);
                show(&mut app)
            });
            wrong.extend(difference(case, size, &a, &b));
        }
    }
    let errors = card.take_errors();
    assert!(errors.is_empty(), "{}: {errors:#?}", card.name());
    assert!(wrong.is_empty(), "{}:\n{}", card.name(), wrong.join("\n"));
}

#[test]
fn blocks_from_before_a_move_stay() {
    let Some(card) = common::card() else {
        return eprintln!("no graphics card, so no app can move to it");
    };
    let mut wrong = Vec::new();
    for case in cases() {
        let size = SIZES[0];
        let mut own = viewer(processor(), size);
        upload(&mut own, case);
        let wanted = show(&mut own);
        let soft = soft::open(Settings { threads: Some(1), ..Settings::default() });
        let device = Arc::new(Auto::new(
            soft,
            std::time::Duration::from_secs(1000),
            Arc::new(move || Some(Arc::new(card.clone()) as Arc<dyn Device>)),
        ));
        let mut app = viewer(device.clone(), size);
        // One texture has been drawn before the move, and one was only given to OpenGL.
        let drawn = upload(&mut app, case);
        wrong.extend(difference(case, size, &wanted, &show(&mut app)));
        upload(&mut app, case);
        assert!(device.move_now(), "the app moves to the card");
        wrong.extend(
            difference(case, size, &wanted, &show(&mut app)).map(|w| format!("not drawn before: {w}")),
        );
        gl!(app, glBindTexture(TEXTURE_2D, drawn));
        wrong.extend(difference(case, size, &wanted, &show(&mut app)).map(|w| format!("drawn before: {w}")));
        upload(&mut app, case);
        wrong
            .extend(difference(case, size, &wanted, &show(&mut app)).map(|w| format!("after the move: {w}")));
    }
    assert!(wrong.is_empty(), "{}:\n{}", card.name(), wrong.join("\n"));
}
