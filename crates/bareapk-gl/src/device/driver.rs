//! The block of numbers that shaders get from a back end.

use super::{Channel, Compare, Draw, Filter, Resources, Sampled, Wrap};
use crate::glsl::lower::driver::{self, flags};
use crate::glsl::types::Scalar;

/// The largest point.
pub const MOST_POINT: f32 = 1024.0;

/// The bytes of the block. A compute shader has no draw.
pub fn numbers(r: &Resources<'_>, draw: Option<&Draw<'_>>) -> Vec<u8> {
    let mut out = vec![0u8; driver::size(r.samplers.len())];
    let mut put = |at: u32, words: &[u32]| {
        for (i, w) in words.iter().enumerate() {
            out[at as usize + 4 * i..][..4].copy_from_slice(&w.to_le_bytes());
        }
    };
    if let Some(draw) = draw {
        let (view, (near, far)) = (draw.viewport, draw.depth_range);
        let samples = draw.target.samples.max(1);
        put(driver::LAYER, &[draw.layer.unwrap_or(0)]);
        put(driver::DEPTH_RANGE, &[near.to_bits(), far.to_bits(), (far - near).to_bits(), samples]);
        let two = |v: i32| (2.0 / v.max(1) as f32).to_bits();
        put(driver::POINT, &[two(view.width), two(view.height), MOST_POINT.to_bits()]);
    }
    for (i, image) in r.images.iter().enumerate() {
        put(driver::IMAGES + 4 * i as u32, &[image.texels]);
    }
    let slots = &r.program.linked().samplers;
    for (i, (s, slot)) in r.samplers.iter().zip(slots).enumerate() {
        let at = driver::TEXTURES + driver::TEXTURE_SIZE * i as u32;
        put(at, &[flags_of(s), s.state.lod[0], s.state.lod[1], s.texels]);
        if s.state.wrap.contains(&Wrap::Border) {
            put(at + 16, &border(s, slot.ty.scalar != Scalar::Float));
        }
    }
    out
}

fn flags_of(s: &Sampled) -> u32 {
    let ways = s.state.wrap.iter().enumerate().fold(0, |all, (n, w)| {
        let way = match w {
            Wrap::Repeat => 0,
            Wrap::Clamp | Wrap::MirrorOnce => 1,
            Wrap::Mirror => 2,
            Wrap::Border => 3,
        };
        all | way << (4 * n)
    });
    let bit = |on: bool, at: u32| u32::from(on) << at;
    // The number of a test is the sum of the bits for the answers that pass.
    let test = s.state.compare.unwrap_or(Compare::LessEqual) as u32;
    ways | bit(s.state.levels.is_some(), flags::MIPS)
        | bit(s.state.levels == Some(Filter::Linear), flags::MIXES_MIPS)
        | bit(s.state.minify == Filter::Linear, flags::SMALL_IS_SMOOTH)
        | bit(s.state.magnify == Filter::Linear, flags::LARGE_IS_SMOOTH)
        | test << flags::COMPARES
}

/// The color of the border in the order of the texture, and inside of what its format can hold.
pub fn border(s: &Sampled, whole: bool) -> [u32; 4] {
    if s.stencil {
        return [s.state.border[0].min(255), 0, 0, 1];
    }
    let format = s.texture.as_ref().map(|t| t.description().format);
    let b = format.map_or(s.state.border, |f| f.held(s.state.border));
    s.order.map(|c| match c {
        Channel::R => b[0],
        Channel::G => b[1],
        Channel::B => b[2],
        Channel::A => b[3],
        Channel::Zero => 0,
        Channel::One => {
            if whole {
                1
            } else {
                1.0f32.to_bits()
            }
        }
    })
}
