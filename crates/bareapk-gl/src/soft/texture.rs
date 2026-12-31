//! Pictures in the memory of the processor.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Instant;

use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::raster::pixel::Surface;
use super::samples::{Marks, Planes};
use crate::device::store::Store;
use crate::device::{Description, Kind, OutOfMemory, Rect, Region, Texture};
use crate::pixels::convert::{read_texel, write_texel};
use crate::pixels::format::{Base, Class, Format};
use crate::pixels::unpack::unpack;

/// Where the texels of a level are.
#[derive(Clone, Copy, Debug, Default)]
pub struct Level {
    /// Bytes in front of the level.
    pub start: usize,
    pub width: u32,
    pub height: u32,
    /// Layers, sides, or the depth.
    pub depth: u32,
    /// Bytes from one row to the next, and from one layer to the next.
    pub row: usize,
    pub layer: usize,
}

pub struct SoftTexture {
    description: Description,
    levels: Vec<Level>,
    /// For a picture with several samples.
    planes: Option<Planes>,
    pages: RwLock<Store>,
    /// The app does not need the pixels, and nobody has written new ones.
    given_up: AtomicBool,
    /// Nobody has written into the memory, so the system has given none yet.
    fresh: AtomicBool,
    /// The last [moment](NOW) when somebody used the pixels, or [`RESTED`].
    used: AtomicU32,
    /// The same picture in another back end, which has the pixels from then on.
    moved: OnceLock<Arc<dyn Texture>>,
}

/// The present moment, for all pictures. Whoever draws keeps it up to date with [`tick`].
static NOW: AtomicU32 = AtomicU32::new(0);
/// Moments in a second.
const MOMENTS: u128 = 2;
/// Moments without a use after which a picture gets small.
const IDLE: u32 = 4;
/// The picture is small, or it stays as it is.
const RESTED: u32 = u32::MAX;

/// Starts the next moment when it is time for it. Then it says true.
pub fn tick() -> bool {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    let now = (START.elapsed().as_millis() * MOMENTS / 1000) as u32;
    NOW.swap(now, Ordering::Relaxed) != now
}

/// The largest picture, in bytes. More than this is a fault of the app.
const MOST: usize = 1 << 31;

impl SoftTexture {
    pub fn new(description: Description) -> Result<Self, OutOfMemory> {
        let texel = description.format.bytes();
        let (mut levels, mut at) = (Vec::new(), 0usize);
        for level in 0..description.levels.max(1) {
            let [width, height, depth] = description.size(level);
            let row = texel * width as usize;
            let layer = row.checked_mul(height as usize).ok_or(OutOfMemory)?;
            levels.push(Level { start: at, width, height, depth, row, layer });
            let size = layer.checked_mul(depth as usize).ok_or(OutOfMemory)?;
            // Compiled loops read whole vectors, so a level starts at a multiple of 16.
            at = at.checked_add(size).ok_or(OutOfMemory)?.next_multiple_of(16);
        }
        let mut planes = None;
        if description.samples > 1 {
            let (made, all) = Planes::new(&levels[0], at, description.samples as usize).ok_or(OutOfMemory)?;
            (planes, at) = (Some(made), all);
        }
        if at > MOST {
            return Err(OutOfMemory);
        }
        let pages = RwLock::new(Store::new(at).ok_or(OutOfMemory)?);
        Ok(Self {
            description,
            levels,
            planes,
            pages,
            given_up: AtomicBool::new(true),
            fresh: AtomicBool::new(true),
            used: AtomicU32::new(NOW.load(Ordering::Relaxed)),
            moved: OnceLock::new(),
        })
    }

    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    pub fn planes(&self) -> Option<&Planes> {
        self.planes.as_ref()
    }

    /// Bytes of a texel, or of one of its samples.
    pub fn texel(&self) -> usize {
        self.description.format.bytes()
    }

    /// A layer that is drawn into. `at` is the memory of the picture. None when there is no such layer.
    pub fn surface(&self, at: *mut u8, level: u32, layer: u32, base: Base) -> Option<Surface> {
        let level = self.levels.get(level as usize).filter(|l| layer < l.depth)?;
        let marks = self.planes.map(|p| Marks {
            // SAFETY: the marks lie in the memory of the picture.
            at: unsafe { at.add(p.mark(0, 0, layer)) },
            row: p.row,
            width: level.width as i32,
            height: level.height as i32,
            samples: self.description.samples as usize,
        });
        Some(Surface {
            // SAFETY: the layer lies in the memory of the picture.
            at: unsafe { at.add(level.start + level.layer * layer as usize) },
            format: self.description.format,
            row: level.row,
            pixel: self.texel(),
            base,
            plane: self.planes.map_or(0, |p| p.plane),
            marks,
        })
    }

    /// Calls a function with the bytes of each row of a region, for one sample after the other.
    fn sample_rows(&self, bytes: &mut [u8], region: &Region, see: &mut dyn FnMut(&mut [u8])) {
        let ([x, y, z], [width, height, depth]) = (region.at, region.size);
        let l = &self.levels[0];
        if region.level > 0 || x + width > l.width || y + height > l.height {
            return;
        }
        let area = Rect::new(x as i32, y as i32, width as i32, height as i32);
        for sample in 0..self.description.samples as usize {
            let layers = (z..z + depth).filter_map(|z| self.surface(bytes.as_mut_ptr(), 0, z, Base::Rgba));
            layers.for_each(|s| s.sample_rows(&area, sample, see));
        }
    }

    fn note_use(&self) {
        self.used.store(NOW.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    pub fn read_pages(&self) -> RwLockReadGuard<'_, Store> {
        self.note_use();
        let pages = self.pages.read();
        if pages.is_open() {
            return pages;
        }
        drop(pages);
        RwLockWriteGuard::downgrade(self.open_pages())
    }

    pub fn write_pages(&self) -> RwLockWriteGuard<'_, Store> {
        self.note_use();
        self.given_up.store(false, Ordering::Relaxed);
        self.open_pages()
    }

    fn open_pages(&self) -> RwLockWriteGuard<'_, Store> {
        let mut pages = self.pages.write();
        pages.open();
        pages
    }

    /// Whether the memory has never been used. Who asks will write into all of it.
    pub fn take_fresh(&self) -> bool {
        self.fresh.swap(false, Ordering::Relaxed)
    }

    pub fn give_up(&self) {
        self.given_up.store(true, Ordering::Relaxed);
    }

    /// Frees memory while nobody draws. Pixels that nobody needs are zero after this, and all others come back.
    pub fn rest(&self) {
        // Somebody who has the lock uses the picture.
        let Some(mut pages) = self.pages.try_write() else { return };
        if self.moved.get().is_some() {
            return;
        }
        if self.given_up.load(Ordering::Relaxed) {
            pages.clear();
            self.fresh.store(true, Ordering::Relaxed);
        } else {
            pages.pack();
        }
    }

    /// Frees memory when nobody has used the picture for some time, while others are drawn. Gives the bytes that it looked at.
    pub fn rest_if_idle(&self) -> usize {
        let (used, now) = (self.used.load(Ordering::Relaxed), NOW.load(Ordering::Relaxed));
        if used == RESTED || now.wrapping_sub(used) < IDLE {
            return 0;
        }
        self.used.store(RESTED, Ordering::Relaxed);
        self.rest();
        self.pages.read().len()
    }

    /// Whether another back end can take the picture. The samples of a pixel cannot be written there.
    pub fn can_move(&self) -> bool {
        self.description.samples <= 1 || self.given_up.load(Ordering::Relaxed)
    }

    /// Gives the pixels to a picture of another back end, which stands for this one from now on.
    pub fn move_to(&self, new: Arc<dyn Texture>) {
        let mut pages = self.open_pages();
        if self.description.samples <= 1 && !self.given_up.load(Ordering::Relaxed) {
            for (level, l) in self.levels.iter().enumerate() {
                let region = Region { level: level as u32, at: [0; 3], size: [l.width, l.height, l.depth] };
                new.write(region, &pages.bytes()[l.start..l.start + l.layer * l.depth as usize]);
            }
        }
        *pages = Store::default();
        let _ = self.moved.set(new);
    }

    /// The places of the rows in a part of a level.
    fn rows(&self, region: &Region) -> impl Iterator<Item = std::ops::Range<usize>> + use<> {
        let level = self.levels.get(region.level as usize).copied().unwrap_or_default();
        let texel = self.texel();
        let ([x, y, z], [width, height, depth]) = (region.at, region.size);
        let fits = x + width <= level.width && y + height <= level.height && z + depth <= level.depth;
        let (height, depth) = if fits { (height, depth) } else { (0, 0) };
        (z..z + depth).flat_map(move |z| {
            (y..y + height).map(move |y| {
                let start =
                    level.start + level.layer * z as usize + level.row * y as usize + texel * x as usize;
                start..start + texel * width as usize
            })
        })
    }

    /// Joins the texels of a level in pairs for the next one.
    fn halve(&self, level: u32, bytes: &mut [u8]) {
        let (from, to) = (self.levels[level as usize - 1], self.levels[level as usize]);
        let format = self.description.format;
        if self.description.kind != Kind::D3 && from.width > 1 {
            match format {
                Format::R8 => return halve_bytes::<1>(&from, &to, bytes),
                Format::Rg8 => return halve_bytes::<2>(&from, &to, bytes),
                Format::Rgba8 => return halve_bytes::<4>(&from, &to, bytes),
                _ => {}
            }
        }
        let texel = self.texel();
        let is_3d = self.description.kind == Kind::D3;
        for z in 0..to.depth {
            for y in 0..to.height {
                for x in 0..to.width {
                    let far = |v: u32, size: u32| [(v * 2).min(size - 1), (v * 2 + 1).min(size - 1)];
                    let (xs, ys) = (far(x, from.width), far(y, from.height));
                    let zs = if is_3d { far(z, from.depth) } else { [z, z] };
                    let mut sum = [0.0f32; 4];
                    for z in zs {
                        for y in ys {
                            for x in xs {
                                let at = from.start
                                    + from.layer * z as usize
                                    + from.row * y as usize
                                    + texel * x as usize;
                                let v = to_light(format, read_texel(format, &bytes[at..at + texel]));
                                sum.iter_mut().zip(v).for_each(|(s, v)| *s += v / 8.0);
                            }
                        }
                    }
                    let at = to.start + to.layer * z as usize + to.row * y as usize + texel * x as usize;
                    write_texel(format, from_light(format, sum), &mut bytes[at..at + texel]);
                }
            }
        }
    }
}

/// [`SoftTexture::halve`] for texels of `N` bytes, each of them a number. The mean needs no way through floats.
fn halve_bytes<const N: usize>(from: &Level, to: &Level, bytes: &mut [u8]) {
    let (old, new) = bytes.split_at_mut(to.start);
    let len = to.width as usize * N;
    for z in 0..to.depth as usize {
        for y in 0..to.height as usize {
            let row = |y: usize| {
                let start = from.start + from.layer * z + from.row * y.min(from.height as usize - 1);
                old[start..start + 2 * len].chunks_exact(2 * N)
            };
            let own = &mut new[to.layer * z + to.row * y..][..len];
            let pairs = row(2 * y).zip(row(2 * y + 1));
            for (to, (a, b)) in own.as_chunks_mut::<N>().0.iter_mut().zip(pairs) {
                let sum =
                    |c: usize| [a[c], a[c + N], b[c], b[c + N]].iter().map(|v| u16::from(*v)).sum::<u16>();
                *to = std::array::from_fn(|c| ((sum(c) + 2) >> 2) as u8);
            }
        }
    }
}

/// The numbers of a color as amounts of light.
pub fn to_light(format: Format, v: [u32; 4]) -> [f32; 4] {
    let v = v.map(f32::from_bits);
    if format.is_srgb() { [linear(v[0]), linear(v[1]), linear(v[2]), v[3]] } else { v }
}

/// The opposite of [`to_light`].
pub fn from_light(format: Format, v: [f32; 4]) -> [u32; 4] {
    let v = if format.is_srgb() { [curved(v[0]), curved(v[1]), curved(v[2]), v[3]] } else { v };
    v.map(f32::to_bits)
}

pub fn linear(v: f32) -> f32 {
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

pub fn curved(v: f32) -> f32 {
    if v <= 0.003_130_8 { v.max(0.0) * 12.92 } else { 1.055 * v.min(1.0).powf(1.0 / 2.4) - 0.055 }
}

impl Texture for SoftTexture {
    fn description(&self) -> &Description {
        &self.description
    }

    fn write(&self, region: Region, data: &[u8]) {
        let mut pages = self.write_pages();
        if let Some(new) = self.moved.get() {
            drop(pages);
            return new.write(region, data);
        }
        let bytes = pages.bytes_mut();
        let row = (region.size[0] as usize * self.texel()).max(1);
        if self.planes.is_some() {
            let mut data = data.chunks_exact(row);
            let mut next = |to: &mut [u8]| data.next().into_iter().for_each(|from| to.copy_from_slice(from));
            return self.sample_rows(bytes, &region, &mut next);
        }
        for (to, from) in self.rows(&region).zip(data.chunks_exact(row)) {
            bytes[to].copy_from_slice(from);
        }
    }

    fn read(&self, region: Region) -> Vec<u8> {
        let mut out = Vec::new();
        if self.planes.is_some() {
            let mut pages = self.open_pages();
            if let Some(new) = self.moved.get() {
                drop(pages);
                return new.read(region);
            }
            // Only a picture with as many samples takes these bytes, so nobody else has to know their order.
            self.sample_rows(pages.bytes_mut(), &region, &mut |row| out.extend(&*row));
            return out;
        }
        let pages = self.read_pages();
        if let Some(new) = self.moved.get() {
            drop(pages);
            return new.read(region);
        }
        self.rows(&region).for_each(|r| out.extend(&pages.bytes()[r]));
        out
    }

    fn copy(&self, to: Region, from: &Arc<dyn Texture>, at: Region) {
        if let Some(new) = self.moved.get() {
            return new.copy(to, from, at);
        }
        // The other picture can be this one.
        let data = from.read(at);
        self.write(to, &data);
    }

    fn look(&self, opaque: bool, see: &mut dyn FnMut(&[u8], usize)) {
        if let Some(new) = self.moved.get() {
            return new.look(opaque, see);
        }
        let d = &self.description;
        let below = self.read(Region { level: 0, at: [0; 3], size: [d.width, d.height, 1] });
        let row = d.width as usize * 4;
        let mut out = Vec::with_capacity(below.len());
        below.chunks_exact(row.max(1)).rev().for_each(|r| out.extend(r));
        if opaque {
            out.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
        }
        see(&out, row);
    }

    fn make_levels(&self, first: u32, last: u32) {
        let whole = !matches!(self.description.format.class(), Class::Float);
        if whole || self.description.samples > 1 {
            return;
        }
        let mut pages = self.write_pages();
        if let Some(new) = self.moved.get() {
            drop(pages);
            return new.make_levels(first, last);
        }
        let last = last.min(self.levels.len() as u32 - 1);
        (first + 1..=last).for_each(|level| self.halve(level, pages.bytes_mut()));
    }
}

/// The picture of this back end behind a name for any.
pub fn own(texture: &Arc<dyn Texture>) -> Option<&SoftTexture> {
    let any: &dyn std::any::Any = moved(texture).unwrap_or(texture).as_ref();
    any.downcast_ref()
}

/// The picture that stands for one of this back end after a move.
pub fn moved(texture: &Arc<dyn Texture>) -> Option<&Arc<dyn Texture>> {
    let any: &dyn std::any::Any = texture.as_ref();
    any.downcast_ref::<SoftTexture>()?.moved.get()
}

/// A copy of some levels of a picture that belongs to a card. Blocks become texels.
pub fn copy_of(from: &dyn Texture, first: u32, levels: u32) -> Result<Arc<dyn Texture>, OutOfMemory> {
    let mut d = Description { samples: 1, target: false, storage: false, ..from.description().clone() };
    let blocks = match d.format {
        Format::Compressed(c) => {
            d.format = c.unpacked(false);
            Some(c)
        }
        _ => None,
    };
    let made = SoftTexture::new(d.clone())?;
    for level in first..first.saturating_add(levels).min(d.levels) {
        let region = Region { level, at: [0; 3], size: d.size(level) };
        let texels = from.read(region);
        let Some(c) = blocks else {
            made.write(region, &texels);
            continue;
        };
        let [width, height, _] = region.size.map(|v| v as usize);
        let pictures = texels.chunks_exact(c.size(width, height).max(1));
        let texels: Vec<u8> = pictures.flat_map(|p| unpack(c, width, height, p, false, false)).collect();
        made.write(region, &texels);
    }
    Ok(Arc::new(made))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(format: Format, width: u32, height: u32) -> SoftTexture {
        SoftTexture::new(Description {
            kind: Kind::D2,
            format,
            width,
            height,
            depth: 1,
            levels: 3,
            samples: 1,
            target: true,
            storage: false,
        })
        .unwrap()
    }

    #[test]
    fn parts_and_levels() {
        let t = picture(Format::Rgba8, 4, 4);
        let whole = Region { level: 0, at: [0; 3], size: [4, 4, 1] };
        t.write(whole, &[[40, 80, 120, 255]; 16].concat());
        t.write(Region { level: 0, at: [0; 3], size: [2, 1, 1] }, &[0; 8]);
        assert_eq!(
            t.read(Region { level: 0, at: [1, 0, 0], size: [2, 1, 1] }),
            [0, 0, 0, 0, 40, 80, 120, 255]
        );
        t.make_levels(0, 9);
        let small = |level, size| t.read(Region { level, at: [0; 3], size });
        assert_eq!(small(1, [1, 1, 1]), [20, 40, 60, 128]);
        assert_eq!(small(2, [1, 1, 1]), [35, 70, 105, 223]);
        assert!(t.read(Region { level: 0, at: [3, 0, 0], size: [2, 1, 1] }).is_empty());
    }

    #[test]
    fn levels_of_bytes_are_those_of_floats() {
        for (width, height) in [(9, 7), (2, 1), (16, 5)] {
            let texels: Vec<u8> = (0..width * height).map(|i| (i * 37 % 251) as u8).collect();
            let whole = Region { level: 0, at: [0; 3], size: [width, height, 1] };
            let [bytes, floats] = [Format::R8, Format::R32Float].map(|format| {
                let t = picture(format, width, height);
                match format {
                    Format::R8 => t.write(whole, &texels),
                    _ => {
                        let all = texels.iter().flat_map(|v| (f32::from(*v) / 255.0).to_le_bytes());
                        t.write(whole, &all.collect::<Vec<_>>());
                    }
                }
                t.make_levels(0, 1);
                t.read(Region { level: 1, at: [0; 3], size: [width / 2, (height / 2).max(1), 1] })
            });
            for (own, float) in bytes.iter().zip(floats.as_chunks::<4>().0) {
                assert!((f32::from(*own) - f32::from_le_bytes(*float) * 255.0).abs() < 0.51);
            }
        }
    }

    #[test]
    fn pictures_that_nobody_uses_get_small() {
        let t = picture(Format::Rgba8, 256, 64);
        let whole = Region { level: 0, at: [0; 3], size: [256, 64, 1] };
        let texels = [7, 8, 9, 255].repeat(256 * 64);
        t.write(whole, &texels);
        assert_eq!(t.rest_if_idle(), 0);
        t.used.fetch_sub(IDLE, Ordering::Relaxed);
        assert!(t.rest_if_idle() > 0 && !t.pages.read().is_open());
        assert_eq!(t.rest_if_idle(), 0);
        assert!(t.read(whole) == texels && t.pages.read().is_open());
    }

    #[test]
    fn light_is_mixed_and_not_numbers() {
        assert!((curved(linear(0.5)) - 0.5).abs() < 1e-5 && (linear(0.5) - 0.214).abs() < 1e-3);
        let t = picture(Format::Srgba8, 2, 1);
        t.write(Region { level: 0, at: [0; 3], size: [2, 1, 1] }, &[0, 0, 0, 255, 255, 255, 255, 255]);
        t.make_levels(0, 1);
        assert_eq!(t.read(Region { level: 1, at: [0; 3], size: [1, 1, 1] }), [188, 188, 188, 255]);
    }
}
