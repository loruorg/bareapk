//! Fills and copies rows of pixels without a shader.

use std::sync::Arc;

use super::bind::Locks;
use super::pool::Pool;
use super::raster::pixel::Surface;
use super::texture::{SoftTexture, from_light, own};
use crate::device::{Attachment, Blit, Clear, Rect, Region, Target, Texture};
use crate::pixels::convert::{read_texel, write_texel};
use crate::pixels::format::{Base, Class, Format};

/// Writes the same bytes again and again.
fn fill(row: &mut [u8], texel: &[u8]) {
    if row.len() < texel.len() {
        return;
    }
    row[..texel.len()].copy_from_slice(texel);
    let mut done = texel.len();
    while done < row.len() {
        let more = done.min(row.len() - done);
        row.copy_within(..more, done);
        done += more;
    }
}

/// New bytes for one picture.
struct Fill {
    surface: Surface,
    what: What,
    /// The memory of the picture was never used.
    fresh: bool,
}

enum What {
    /// All bytes of a pixel, and how many they are.
    Texel([u8; 16], usize),
    /// Some components of a color: their numbers, and a bit for each.
    Color([u32; 4], u8),
    /// The depth beside a stencil.
    Depth(f32),
    /// Some bits of the stencil, which has this many bytes in front of it.
    Stencil { value: u8, mask: u8, skip: usize },
}

impl Fill {
    fn new(a: &Attachment, surface: Surface, what: What) -> Self {
        // A picture with several layers or levels is written only in a part.
        let is_whole = |t: &&SoftTexture| t.description().depth == 1 && t.description().levels <= 1;
        let fresh = own(&a.texture).filter(is_whole).is_some_and(SoftTexture::take_fresh);
        Self { surface, what, fresh }
    }

    fn color(a: &Attachment, surface: Surface, mut value: [u32; 4], mask: u8) -> Self {
        let format = surface.format;
        if format.class() == Class::Float {
            if surface.base == Base::Rgb {
                value[3] = 1.0f32.to_bits();
            }
            value = from_light(format, value.map(f32::from_bits));
        }
        if mask != 15 {
            return Self::new(a, surface, What::Color(value, mask));
        }
        let mut texel = [0; 16];
        write_texel(format, value, &mut texel[..format.bytes()]);
        Self::new(a, surface, What::Texel(texel, format.bytes()))
    }

    fn depth(a: &Attachment, surface: Surface, value: f32) -> Self {
        let mut texel = [0; 16];
        let what = match surface.format.bytes() {
            2 => {
                texel[..2].copy_from_slice(&((value * 65535.0).round() as u16).to_le_bytes());
                What::Texel(texel, 2)
            }
            4 => {
                texel[..4].copy_from_slice(&value.to_le_bytes());
                What::Texel(texel, 4)
            }
            _ => What::Depth(value),
        };
        Self::new(a, surface, what)
    }

    /// Works on a part of the picture.
    fn run(&self, area: &Rect) {
        let format = self.surface.format;
        if self.fresh {
            let start = self.surface.sample(area.x, area.y, 0) as usize;
            let end = start
                + self.surface.row * (area.height - 1) as usize
                + self.surface.pixel * area.width as usize;
            // Without this, every page is a fault of its own.
            let page = bareapk_mem::page_size();
            let (first, last) = (start & !(page - 1), end.next_multiple_of(page));
            bareapk_mem::populate(first, last - first);
        }
        match self.what {
            What::Texel(texel, size) => self.surface.change(area, true, &mut |row| fill(row, &texel[..size])),
            What::Color(value, mask) => self.surface.change(area, false, &mut |row| {
                for t in row.chunks_exact_mut(format.bytes()) {
                    let old = read_texel(format, t);
                    let v = std::array::from_fn(|i| if mask >> i & 1 != 0 { value[i] } else { old[i] });
                    write_texel(format, v, t);
                }
            }),
            What::Depth(value) => self.surface.change(area, false, &mut |row| {
                let depths = row.chunks_exact_mut(format.bytes());
                depths.for_each(|t| t[..4].copy_from_slice(&value.to_le_bytes()));
            }),
            What::Stencil { value, mask, skip } => self.surface.change(area, false, &mut |row| {
                for t in row.chunks_exact_mut(format.bytes()) {
                    t[skip] = t[skip] & !mask | value & mask;
                }
            }),
        }
    }
}

/// Pixels that are worth one more thread.
const LARGE: usize = 1 << 17;
/// Rows of a part. Groups of pixels have two.
const ROWS: i32 = 32;

/// Calls a function for parts of an area that share no row and no group of pixels.
fn in_parts(pool: &Pool, area: &Rect, part: &(dyn Fn(&Rect) + Sync)) {
    let helpers = area.width as usize * area.height as usize / LARGE;
    let first = area.y.div_euclid(ROWS);
    let count = (area.y + area.height - 1).div_euclid(ROWS) - first + 1;
    if helpers == 0 {
        return part(area);
    }
    pool.run(count as usize, helpers, &|i| {
        let rows = Rect::new(area.x, (first + i as i32) * ROWS, area.width, ROWS);
        part(&rows.intersect(area));
    });
}

pub fn clear(pool: &Pool, target: &Target, c: &Clear) {
    let area = c.area.intersect(&Rect::new(0, 0, target.width as i32, target.height as i32));
    if area.is_empty() {
        return;
    }
    let mut locks = Locks::default();
    let mut fills = Vec::new();
    for (a, value) in target.colors.iter().zip(&c.colors) {
        let (Some(a), Some((value, mask))) = (a, value) else { continue };
        let Some(s) = locks.surface(a) else { continue };
        fills.push(Fill::color(a, s, *value, *mask));
    }
    let depth = c.depth.map(|d| d.clamp(0.0, 1.0));
    let both = match (&target.depth, &target.stencil, depth, c.stencil) {
        (Some(a), Some(b), Some(depth), Some((stencil, 255)))
            if Arc::ptr_eq(&a.texture, &b.texture) && (a.level, a.layer) == (b.level, b.layer) =>
        {
            let surface = locks.surface(a).filter(|s| s.format == Format::Depth32Stencil8);
            surface.map(|surface| {
                let mut texel = [0; 16];
                texel[..4].copy_from_slice(&depth.to_le_bytes());
                texel[4] = stencil;
                Fill::new(a, surface, What::Texel(texel, 8))
            })
        }
        _ => None,
    };
    if let Some(both) = both {
        fills.push(both);
    } else {
        if let (Some(a), Some(value)) = (&target.depth, depth) {
            fills.extend(locks.surface(a).map(|s| Fill::depth(a, s, value)));
        }
        if let (Some(a), Some((value, mask))) = (&target.stencil, c.stencil) {
            fills.extend(locks.surface(a).map(|surface| {
                let is_alone = surface.format == Format::Stencil8;
                let what = if is_alone && mask == 255 {
                    What::Texel([value; 16], 1)
                } else {
                    What::Stencil { value, mask, skip: if is_alone { 0 } else { 4 } }
                };
                Fill::new(a, surface, what)
            }));
        }
    }
    // One after the other, because depth and stencil can lie in the same bytes.
    fills.iter().for_each(|fill| in_parts(pool, &area, &|part| fill.run(part)));
}

/// Copies whole pixels when the picture is neither scaled nor changed. False when a shader has to do it.
pub fn copy(pool: &Pool, b: &Blit<'_>) -> bool {
    let [sx, sy, sx1, sy1] = b.source;
    let [dx, dy, dx1, dy1] = b.place;
    let (width, height) = (sx1 - sx, sy1 - sy);
    if b.depth
        || b.stencil
        || b.colors != 1
        || (dx1 - dx, dy1 - dy) != (width, height)
        || width < 0
        || height < 0
    {
        return false;
    }
    let (Some(Some(from)), Some(Some(to))) = (b.from.colors.get(b.color), b.to.colors.first()) else {
        return false;
    };
    let (Some(source), Some(place)) = (own(&from.texture), own(&to.texture)) else { return false };
    let (many, one) = (source.description(), place.description());
    let joins = many.samples > 1 && many.format.class() == Class::Float;
    if many.format != one.format
        || (many.samples > 1 && !joins)
        || one.samples > 1
        || from.base != to.base
        || std::ptr::eq(source, place)
    {
        return false;
    }
    let whole = |t: &Target| Rect::new(0, 0, t.width as i32, t.height as i32);
    let readable = whole(b.from);
    let readable = Rect::new(readable.x - sx + dx, readable.y - sy + dy, readable.width, readable.height);
    let area = Rect::new(dx, dy, width, height);
    let area = area.intersect(&readable).intersect(&whole(b.to)).intersect(&b.scissor);
    if area.is_empty() {
        return true;
    }
    if joins {
        let mut locks = Locks::default();
        if let (Some(place), Some(source)) = (locks.surface(to), locks.source(from)) {
            in_parts(pool, &area, &|part| source.join(&place, part, (sx - dx, sy - dy)));
        }
        return true;
    }
    let size = [area.width as u32, area.height as u32, 1];
    let at = [(area.x - dx + sx) as u32, (area.y - dy + sy) as u32, from.layer];
    let data = from.texture.read(Region { level: from.level, at, size });
    to.texture.write(Region { level: to.level, at: [area.x as u32, area.y as u32, to.layer], size }, &data);
    true
}
