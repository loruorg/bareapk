//! The block of numbers that shaders get from a back end.

use super::{Draw, Resources, Wrap};
use crate::glsl::lower::driver;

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
    for (i, s) in r.samplers.iter().enumerate() {
        let wrap = s.state.wrap.iter().enumerate().fold(0, |all, (n, w)| {
            let v = match w {
                Wrap::Repeat => 0,
                Wrap::Mirror => 2,
                _ => 1,
            };
            all | v << (4 * n)
        });
        let levels = u32::from(s.state.levels.is_some()) << 12;
        let at = driver::TEXTURES + driver::TEXTURE_SIZE * i as u32;
        put(at, &[wrap | levels, s.state.lod[0], s.state.lod[1], s.texels]);
    }
    out
}
