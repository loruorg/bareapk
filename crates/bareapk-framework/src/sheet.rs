//! The picture of a layer. One thread draws into it, others read it, and it is packed while nothing changes.

use std::ops::{Deref, Range};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bareapk_gfx::geom::IRect;
use bareapk_gfx::raster::rows::{Cover, cover};
use bareapk_gl::show;
use parking_lot::{Mutex, RwLock, RwLockReadGuard};

use crate::screen::Picture;

pub(crate) struct Sheet {
    pub width: u32,
    pub height: u32,
    pixels: RwLock<Pixels>,
    /// Changes when somebody has drawn.
    version: AtomicU64,
    covers: Mutex<Covers>,
}

/// What each row shows, for a screen that puts several pictures together.
struct Covers {
    rows: Arc<Vec<Cover>>,
    /// Rows that somebody has drawn since then.
    stale: Range<usize>,
}

pub(crate) enum Pixels {
    Plain(Vec<u8>),
    Packed(Packed),
}

pub(crate) struct Packed {
    bytes: Box<[u8]>,
    looked: AtomicBool,
}

/// Pixels to look at. Premultiplied RGBA, rows from the top without gaps.
pub(crate) enum Look<'a> {
    Shared(RwLockReadGuard<'a, Pixels>),
    /// The picture stays packed, because one look does not mean that more come.
    Copy(Vec<u8>),
}

impl Deref for Look<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Look::Copy(pixels) => pixels,
            Look::Shared(guard) => match &**guard {
                Pixels::Plain(pixels) => pixels,
                // `Sheet::look` makes a copy in this case.
                Pixels::Packed(_) => &[],
            },
        }
    }
}

impl From<Picture> for Sheet {
    fn from(picture: Picture) -> Self {
        let Picture { width, height, pixels } = picture;
        let covers = Mutex::new(Covers { rows: Arc::default(), stale: 0..height as usize });
        Sheet {
            width,
            height,
            pixels: RwLock::new(Pixels::Plain(pixels)),
            version: AtomicU64::new(0),
            covers,
        }
    }
}

impl Sheet {
    /// Transparent pixels.
    pub fn new(width: u32, height: u32) -> Self {
        Picture { width, height, pixels: vec![0; Self::bytes(width, height)] }.into()
    }

    fn bytes(width: u32, height: u32) -> usize {
        width as usize * height as usize * 4
    }

    fn unpacked(&self, packed: &[u8]) -> Vec<u8> {
        let mut pixels = vec![0; Self::bytes(self.width, self.height)];
        let whole = bareapk_mem::unpack(packed, &mut pixels);
        debug_assert!(whole, "packed pixels come back");
        pixels
    }

    /// The present picture, for somebody who keeps it.
    pub fn copy(&self) -> Picture {
        Picture { width: self.width, height: self.height, pixels: self.look().to_vec() }
    }

    pub fn look(&self) -> Look<'_> {
        // One thread can look at several pictures, and two of them can be the same.
        let guard = self.pixels.read_recursive();
        match &*guard {
            Pixels::Plain(_) => Look::Shared(guard),
            Pixels::Packed(packed) if !packed.looked.swap(true, Ordering::Relaxed) => {
                Look::Copy(self.unpacked(&packed.bytes))
            }
            Pixels::Packed(_) => {
                drop(guard);
                self.draw(IRect::EMPTY, |_| {});
                // It can be packed again meanwhile, and then this is the first look.
                self.look()
            }
        }
    }

    /// What each row shows. `look` keeps others from drawing meanwhile.
    pub fn covers(&self, look: &Look<'_>) -> Arc<Vec<Cover>> {
        let mut covers = self.covers.lock();
        let stale = std::mem::replace(&mut covers.stale, 0..0);
        let width = self.width as usize;
        if !stale.is_empty() && width > 0 {
            let rows = Arc::make_mut(&mut covers.rows);
            rows.resize(self.height as usize, Cover::default());
            let pixels = look.as_chunks::<4>().0.chunks_exact(width);
            let changed = pixels.zip(rows).skip(stale.start).take(stale.len());
            changed.for_each(|(pixels, row)| *row = cover(pixels));
        }
        covers.rows.clone()
    }

    fn note_drawn(&self, rows: Range<usize>) {
        let mut covers = self.covers.lock();
        let stale = &mut covers.stale;
        if stale.is_empty() {
            *stale = rows;
        } else if !rows.is_empty() {
            *stale = stale.start.min(rows.start)..stale.end.max(rows.end);
        }
    }

    /// Lets `f` change the pixels of an area. Nobody sees them before it is done.
    pub fn draw(&self, area: IRect, f: impl FnOnce(&mut [u8])) {
        let mut guard = self.pixels.write();
        if let Pixels::Packed(packed) = &*guard {
            *guard = Pixels::Plain(self.unpacked(&packed.bytes));
        }
        if let Pixels::Plain(pixels) = &mut *guard {
            f(pixels);
            self.version.fetch_add(1, Ordering::Release);
            let row = |y: i32| y.clamp(0, self.height as i32) as usize;
            self.note_drawn(if area.is_empty() { 0..0 } else { row(area.top)..row(area.bottom) });
        }
    }

    /// Lets `f` write all of the pixels anew.
    pub fn fill(&self, f: impl FnOnce(&mut [u8])) {
        let mut guard = self.pixels.write();
        if let Pixels::Packed(_) = &*guard {
            *guard = Pixels::Plain(vec![0; Self::bytes(self.width, self.height)]);
        }
        if let Pixels::Plain(pixels) = &mut *guard {
            f(pixels);
            self.version.fetch_add(1, Ordering::Release);
            self.note_drawn(0..self.height as usize);
        }
    }

    /// Packs the pixels if that saves half of the memory. For a time when nothing is drawn.
    pub fn pack(&self) {
        // Somebody who has the lock uses the picture.
        let Some(mut guard) = self.pixels.try_write() else { return };
        if let Pixels::Plain(pixels) = &*guard {
            let mut out = Vec::new();
            if bareapk_mem::pack(pixels, &mut out, pixels.len() / 2) {
                *guard = Pixels::Packed(Packed { bytes: out.into(), looked: AtomicBool::new(false) });
            }
        }
    }
}

impl show::Pixels for Sheet {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    fn see(&self, f: &mut dyn FnMut(&[u8])) {
        f(&self.look());
    }
}

/// A picture that nobody draws into again.
pub(crate) fn finished(picture: Picture) -> Arc<Sheet> {
    Arc::new(picture.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_sheet_looks_the_same() {
        let sheet = Sheet::new(200, 100);
        let all = IRect::new(0, 0, 200, 100);
        sheet.draw(all, |p| p[4000..9000].fill(200));
        let before = sheet.look().to_vec();
        sheet.pack();
        assert!(matches!(&*sheet.pixels.read(), Pixels::Packed(p) if p.bytes.len() < 1000));
        assert!(sheet.look()[..] == before[..]);
        assert!(matches!(&*sheet.pixels.read(), Pixels::Packed(_)), "one look changes nothing");
        assert!(sheet.look()[..] == before[..]);
        assert!(matches!(&*sheet.pixels.read(), Pixels::Plain(_)), "who looks again comes more often");
        sheet.pack();
        sheet.draw(all, |p| p[0] = 1);
        let after = sheet.look();
        assert_eq!((after[0], &after[1..]), (1, &before[1..]));
    }

    #[test]
    fn rows_are_looked_at_again_after_drawing() {
        let sheet = Sheet::new(10, 4);
        let covers = |sheet: &Sheet| {
            let look = sheet.look();
            sheet.covers(&look).iter().map(|c| (c.from, c.to, c.opaque)).collect::<Vec<_>>()
        };
        let empty = (0, 0, false);
        assert_eq!(covers(&sheet), [empty; 4]);
        sheet.draw(IRect::new(3, 1, 5, 2), |p| p[(10 + 3) * 4..(10 + 5) * 4].fill(255));
        assert_eq!(covers(&sheet), [empty, (3, 5, true), empty, empty]);
        sheet.pack();
        assert_eq!(covers(&sheet), [empty, (3, 5, true), empty, empty]);
        sheet.fill(|p| p.fill(255));
        assert_eq!(covers(&sheet), [(0, 10, true); 4]);
    }
}
