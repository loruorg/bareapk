use std::sync::Arc;

use parking_lot::Mutex;

use super::work::Deep;
use super::{Gpu, open, start, texture, with};
use crate::device::{
    Attachment, Clear, Description, Device, Kind, Rect, Region, Target, Texture, next_target_number,
};
use crate::pixels::format::{Base, Format};

const SIZE: u32 = 4;

/// Each test holds this while it has a card. An app has one, and the driver of Windows that draws on the processor ends the program
/// when two cards compile their shaders at the same time.
static ONE: Mutex<()> = Mutex::new(());

fn picture(gpu: &Arc<Gpu>, format: Format) -> Arc<dyn Texture> {
    sized(gpu, format, SIZE, SIZE)
}

fn sized(gpu: &Arc<Gpu>, format: Format, width: u32, height: u32) -> Arc<dyn Texture> {
    let description = Description {
        kind: Kind::D2,
        format,
        width,
        height,
        depth: 1,
        levels: 1,
        samples: 1,
        target: true,
        storage: false,
    };
    gpu.texture(description).expect("memory for a picture")
}

fn target(picture: &Arc<dyn Texture>) -> Target {
    let texture = picture.clone();
    let color = Attachment { texture, level: 0, layer: 0, layers: 1, base: Base::Rgba };
    let number = next_target_number();
    let (width, height) = (picture.description().width, picture.description().height);
    Target { colors: vec![Some(color)], width, height, samples: 1, number, ..Target::default() }
}

/// The card of this computer, and the same one without its shared memory.
fn both_ways() -> Vec<Arc<Gpu>> {
    let wish = std::env::var("BAREAPK_GL").ok();
    let mut cards: Vec<_> = [(); 2].iter().filter_map(|()| start::open(wish.as_deref())).collect();
    if cards.is_empty() {
        eprintln!("no graphics card, so nothing is tested");
    }
    if !cards.first().is_some_and(|c| c.shares) {
        eprintln!("the card has memory of its own, so there is only one way");
        cards.truncate(1);
    }
    cards.iter_mut().skip(1).for_each(|c| c.shares = false);
    cards.into_iter().map(with).collect()
}

#[test]
fn a_wrong_command_costs_no_other_draw_after_the_first_time() {
    let _one = ONE.lock();
    let Some(gpu) = open(std::env::var("BAREAPK_GL").ok().as_deref()) else {
        eprintln!("no graphics card, so nothing is tested");
        return;
    };
    let (good, bad) = (picture(&gpu, Format::Rgba8), picture(&gpu, Format::Rgba8));
    let (good_target, bad_target) = (target(&good), target(&bad));
    let whole = Region { level: 0, at: [0; 3], size: [SIZE, SIZE, 1] };
    for red in [0.2f32, 0.4, 0.6, 0.8, 1.0] {
        let mut clear = Clear { area: Rect::new(0, 0, SIZE as i32, SIZE as i32), ..Clear::default() };
        clear.colors[0] = Some(([red.to_bits(), 0, 0, 1f32.to_bits()], 15));
        gpu.clear(&good_target, &clear);
        {
            let mut work = gpu.work.lock();
            work.part(&gpu);
            let pass = work.pass(&gpu, &bad_target, None, None, Deep::Apart).expect("a pass");
            // No card takes this one.
            pass.pass.set_viewport(-1e9, 0.0, 1.0, 1.0, 0.0, 1.0);
            work.part(&gpu);
        }
        let first = good.read(whole)[0];
        assert!(!gpu.take_errors().is_empty(), "the card has seen the wrong command");
        if red > 0.2 {
            assert_eq!(first, (red * 255.0).round() as u8);
        }
    }
}

#[test]
fn a_depth_that_nobody_looks_at_has_no_memory() {
    let _one = ONE.lock();
    let Some(gpu) = open(std::env::var("BAREAPK_GL").ok().as_deref()) else {
        eprintln!("no graphics card, so nothing is tested");
        return;
    };
    let deep = picture(&gpu, Format::Depth32Stencil8);
    let is_made = || texture::own(&deep).expect("a picture of the card").is_made();
    let mut target = target(&picture(&gpu, Format::Rgba8));
    let texture = deep.clone();
    let depth = Attachment { texture, level: 0, layer: 0, layers: 1, base: Base::DepthStencil };
    (target.depth, target.stencil) = (Some(depth.clone()), Some(depth));
    let all = Rect::new(0, 0, SIZE as i32, SIZE as i32);
    // Frames of an app that clears everything and draws without a test.
    for depth in [1.0, 0.5, 0.25] {
        let mut clear = Clear { area: all, depth: Some(depth), stencil: Some((7, 255)), ..Clear::default() };
        clear.colors[0] = Some(([0; 4], 15));
        gpu.clear(&target, &clear);
        gpu.tools().darken(&gpu, &target, 0.5, all);
        gpu.flush();
    }
    assert!(!is_made(), "a clear has made the depth");
    // A clear of a part is a draw. Outside of it, the last clear counts.
    let part = Clear { area: Rect::new(0, 0, 1, 1), depth: Some(0.75), ..Clear::default() };
    gpu.clear(&target, &part);
    assert!(is_made());
    let texels = deep.read(Region { level: 0, at: [0; 3], size: [2, 1, 1] });
    let depth = |i: usize| f32::from_le_bytes(texels[i * 8..][..4].try_into().unwrap());
    assert_eq!((depth(0), depth(1), texels[4], texels[12]), (0.75, 0.25, 7, 7));
    assert!(gpu.take_errors().is_empty());
}

#[test]
fn a_window_gets_the_same_pixels() {
    let _one = ONE.lock();
    for gpu in both_ways() {
        for (width, height) in [(1, 1), (5, 7), (64, 48), (257, 3)] {
            let picture = sized(&gpu, Format::Rgba8, width, height);
            let bytes: Vec<u8> = (0..width * height * 4).map(|i| (i * 31 % 251) as u8).collect();
            let row = width as usize * 4;
            for opaque in [false, true] {
                picture.write(Region { level: 0, at: [0; 3], size: [width, height, 1] }, &bytes);
                let mut got = Vec::new();
                gpu.look(&picture, opaque, &mut |seen, stride| {
                    got = seen.chunks(stride).flat_map(|r| &r[..row]).copied().collect();
                });
                // The first row of a picture is the lowest one.
                let mut wanted: Vec<u8> = bytes.chunks(row).rev().flatten().copied().collect();
                if opaque {
                    wanted.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
                }
                let wrong = got.iter().zip(&wanted).position(|(a, b)| a != b);
                let near =
                    wrong.map(|i| (i, got[i & !3..].first_chunk::<4>(), wanted[i & !3..].first_chunk::<4>()));
                assert!(got == wanted, "{width}x{height}, shared: {}, {near:?}", gpu.card.shares);
            }
        }
        assert!(gpu.take_errors().is_empty());
    }
}

#[test]
fn batches_keep_their_own_numbers() {
    const COUNT: u32 = 200;
    let _one = ONE.lock();
    for gpu in both_ways() {
        let picture = sized(&gpu, Format::Rgba8, COUNT, 1);
        let target = target(&picture);
        // Nobody waits for the card between them.
        for i in 0..COUNT {
            let mut clear = Clear { area: Rect::new(i as i32, 0, 1, 1), ..Clear::default() };
            clear.colors[0] = Some(([(i as f32 / 255.0).to_bits(), 0, 0, 1f32.to_bits()], 15));
            gpu.clear(&target, &clear);
            gpu.flush();
        }
        let got = picture.read(Region { level: 0, at: [0; 3], size: [COUNT, 1, 1] });
        let reds: Vec<u32> = got.iter().step_by(4).map(|r| u32::from(*r)).collect();
        assert_eq!(reds, (0..COUNT).collect::<Vec<_>>(), "shared: {}", gpu.card.shares);
        assert!(gpu.take_errors().is_empty());
    }
}
