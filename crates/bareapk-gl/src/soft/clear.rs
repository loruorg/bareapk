//! Fills and copies rows of pixels without a shader.

use std::sync::Arc;

use super::bind::Locks;
use super::texture::{from_light, own};
use crate::device::{Blit, Clear, Rect, Region, Target, Texture};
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

pub fn clear(target: &Target, c: &Clear) {
    let area = c.area.intersect(&Rect::new(0, 0, target.width as i32, target.height as i32));
    if area.is_empty() {
        return;
    }
    let mut locks = Locks::default();
    for (a, value) in target.colors.iter().zip(&c.colors) {
        let (Some(a), Some((value, mask))) = (a, value) else { continue };
        let Some(s) = locks.surface(a) else { continue };
        let mut value = *value;
        if s.format.class() == Class::Float {
            if a.base == Base::Rgb {
                value[3] = 1.0f32.to_bits();
            }
            value = from_light(s.format, value.map(f32::from_bits));
        }
        let size = s.format.bytes();
        let mut texel = [0; 16];
        write_texel(s.format, value, &mut texel[..size]);
        s.change(&area, *mask == 15, &mut |row| {
            if *mask == 15 {
                return fill(row, &texel[..size]);
            }
            for t in row.chunks_exact_mut(size) {
                let old = read_texel(s.format, t);
                let v = std::array::from_fn(|i| if mask >> i & 1 != 0 { value[i] } else { old[i] });
                write_texel(s.format, v, t);
            }
        });
    }
    if let (Some(a), Some(b), Some(depth), Some((stencil, 255))) =
        (&target.depth, &target.stencil, c.depth, c.stencil)
        && Arc::ptr_eq(&a.texture, &b.texture)
        && (a.level, a.layer) == (b.level, b.layer)
        && let Some(s) = locks.surface(a).filter(|s| s.format == Format::Depth32Stencil8)
    {
        let mut texel = [0; 8];
        texel[..4].copy_from_slice(&depth.clamp(0.0, 1.0).to_le_bytes());
        texel[4] = stencil;
        return s.change(&area, true, &mut |row| fill(row, &texel));
    }
    if let (Some(a), Some(value)) = (&target.depth, c.depth)
        && let Some(s) = locks.surface(a)
    {
        let value = value.clamp(0.0, 1.0);
        let size = s.format.bytes();
        s.change(&area, size <= 4, &mut |row| {
            if s.format == Format::Depth16 {
                fill(row, &((value * 65535.0).round() as u16).to_le_bytes());
            } else if size == 4 {
                fill(row, &value.to_le_bytes());
            } else {
                // The stencil lies between the depths.
                row.chunks_exact_mut(size).for_each(|t| t[..4].copy_from_slice(&value.to_le_bytes()));
            }
        });
    }
    if let (Some(a), Some((value, mask))) = (&target.stencil, c.stencil)
        && let Some(s) = locks.surface(a)
    {
        let (size, skip) = (s.format.bytes(), if s.format == Format::Stencil8 { 0 } else { 4 });
        s.change(&area, size == 1 && mask == 255, &mut |row| {
            for t in row.chunks_exact_mut(size) {
                t[skip] = t[skip] & !mask | value & mask;
            }
        });
    }
}

/// Copies whole pixels when the picture is neither scaled nor changed. False when a shader has to do it.
pub fn copy(b: &Blit<'_>) -> bool {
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
            source.join(&place, &area, (sx - dx, sy - dy));
        }
        return true;
    }
    let size = [area.width as u32, area.height as u32, 1];
    let at = [(area.x - dx + sx) as u32, (area.y - dy + sy) as u32, from.layer];
    let data = from.texture.read(Region { level: from.level, at, size });
    to.texture.write(Region { level: to.level, at: [area.x as u32, area.y as u32, to.layer], size }, &data);
    true
}
