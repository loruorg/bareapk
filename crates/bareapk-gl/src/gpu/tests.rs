use std::sync::Arc;

use super::{Gpu, open, texture};
use crate::device::{
    Attachment, Clear, Description, Device, Kind, Rect, Region, Target, Texture, next_target_number,
};
use crate::pixels::format::{Base, Format};

const SIZE: u32 = 4;

fn picture(gpu: &Arc<Gpu>, format: Format) -> Arc<dyn Texture> {
    let description = Description {
        kind: Kind::D2,
        format,
        width: SIZE,
        height: SIZE,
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
    Target { colors: vec![Some(color)], width: SIZE, height: SIZE, samples: 1, number, ..Target::default() }
}

#[test]
fn a_wrong_command_costs_no_other_draw_after_the_first_time() {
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
            let pass = work.pass(&gpu, &bad_target, None, None, false).expect("a pass");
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
