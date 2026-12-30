//! A part of a picture, and smaller pictures.

use super::{PictureError, Pixels, Raw};
use crate::geom::IRect;

/// By which factor the blocks of a JPEG file are made smaller for a sample size.
pub(super) fn native_factor(sample: u32) -> u32 {
    [8, 4, 2].into_iter().find(|f| sample.is_multiple_of(*f)).unwrap_or(1)
}

pub(super) fn apply(raw: Raw, region: Option<IRect>, sample: u32, native: bool) -> Result<Raw, PictureError> {
    let raw = match region {
        Some(r) => crop(raw, r)?,
        None => raw,
    };
    if sample <= 1 {
        return Ok(raw);
    }
    let mut raw = raw;
    let mut sample = sample;
    if native {
        let f = native_factor(sample);
        if f > 1 {
            raw = average(raw, f);
            sample /= f;
        }
    }
    Ok(if sample > 1 { pick(raw, sample) } else { raw })
}

fn crop(raw: Raw, r: IRect) -> Result<Raw, PictureError> {
    let all = IRect::new(0, 0, raw.width as i32, raw.height as i32);
    let r = r.intersect(&all);
    if r.is_empty() {
        return Err(PictureError::BadOptions("rectangle is outside the image"));
    }
    if r == all {
        return Ok(raw);
    }
    let (w, from) = (raw.width as usize * 4, r.left as usize * 4);
    let n = r.width() as usize * 4;
    let rows = r.top as usize..r.bottom as usize;
    fn cut<T: Copy>(v: &[T], w: usize, from: usize, n: usize, rows: std::ops::Range<usize>) -> Vec<T> {
        rows.flat_map(|y| v[y * w + from..][..n].iter().copied()).collect()
    }
    let pixels = match &raw.pixels {
        Pixels::Bytes(b) => Pixels::Bytes(cut(b, w, from, n, rows)),
        Pixels::Words(b) => Pixels::Words(cut(b, w, from, n, rows)),
    };
    Ok(Raw { width: r.width() as u32, height: r.height() as u32, pixels, ..raw })
}

/// Takes one of `n` pixels in each direction, near the middle of each block.
fn pick(raw: Raw, n: u32) -> Raw {
    let (w, h) = ((raw.width / n).max(1), (raw.height / n).max(1));
    let at = |i: u32, size: u32| if size < n { size / 2 } else { i * n + n / 2 };
    fn take<T: Copy>(v: &[T], old: u32, w: u32, h: u32, at: impl Fn(u32, bool) -> u32) -> Vec<T> {
        let mut out = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            let row = at(y, true) as usize * old as usize;
            for x in 0..w {
                out.extend_from_slice(&v[(row + at(x, false) as usize) * 4..][..4]);
            }
        }
        out
    }
    let place = |i: u32, down: bool| at(i, if down { raw.height } else { raw.width });
    let pixels = match &raw.pixels {
        Pixels::Bytes(b) => Pixels::Bytes(take(b, raw.width, w, h, place)),
        Pixels::Words(b) => Pixels::Words(take(b, raw.width, w, h, place)),
    };
    Raw { width: w, height: h, pixels, ..raw }
}

/// The mean of blocks, as a JPEG decoder has it when it makes smaller pictures from the first terms of each block.
fn average(raw: Raw, n: u32) -> Raw {
    let Pixels::Bytes(b) = &raw.pixels else { return pick(raw, n) };
    let (w, h) = (raw.width.div_ceil(n), raw.height.div_ceil(n));
    let stride = raw.width as usize * 4;
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    let mut sums = vec![[0u32; 4]; w as usize];
    for y in 0..h {
        sums.fill([0; 4]);
        let rows = (y * n)..((y + 1) * n).min(raw.height);
        let count = rows.len() as u32;
        for sy in rows {
            let row = b[sy as usize * stride..][..stride].as_chunks::<4>().0;
            for (s, block) in sums.iter_mut().zip(row.chunks(n as usize)) {
                for p in block {
                    for c in 0..4 {
                        s[c] += p[c] as u32;
                    }
                }
            }
        }
        for (x, s) in sums.iter().enumerate() {
            let columns = (raw.width - x as u32 * n).min(n);
            let area = columns * count;
            out.extend(s.map(|v| ((v + area / 2) / area) as u8));
        }
    }
    Raw { width: w, height: h, pixels: Pixels::Bytes(out), ..raw }
}
