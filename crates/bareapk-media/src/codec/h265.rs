//! H.265.

use super::nal::{BitReader, unescape};

/// Width and height from a unit of the kind 33, without its start code.
pub fn size(unit: &[u8]) -> Option<(usize, usize)> {
    if unit.first()? >> 1 & 63 != 33 {
        return None;
    }
    let data = unescape(unit.get(2..)?);
    let mut r = BitReader::new(&data);
    r.skip(4);
    let layers = r.bits(3) as usize;
    // One flag, then the profile and the level of the whole stream.
    r.skip(1 + 96);
    let parts: Vec<(bool, bool)> = (0..layers).map(|_| (r.bit(), r.bit())).collect();
    if layers > 0 {
        r.skip(2 * (8 - layers));
    }
    for (profile, level) in parts {
        r.skip(if profile { 88 } else { 0 } + if level { 8 } else { 0 });
    }
    r.golomb();
    let chroma = r.golomb();
    if chroma == 3 {
        r.bit();
    }
    let (mut width, mut height) = (r.golomb() as usize, r.golomb() as usize);
    if r.bit() {
        let [left, right, top, bottom] = [0; 4].map(|_: i32| r.golomb() as usize);
        let (x, y) = (if matches!(chroma, 1 | 2) { 2 } else { 1 }, if chroma == 1 { 2 } else { 1 });
        width = width.checked_sub(left.checked_add(right)?.checked_mul(x)?)?;
        height = height.checked_sub(top.checked_add(bottom)?.checked_mul(y)?)?;
    }
    (width > 0 && height > 0 && !r.is_over()).then_some((width, height))
}
