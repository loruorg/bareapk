//! The picture of a layer. One thread draws into it, others read it, and it is packed while nothing changes.

use std::ops::{Deref, Range};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bareapk_gfx::geom::IRect;
use bareapk_gfx::raster::rows::{Cover, cover};
use parking_lot::{Mutex, RecursiveRwLock, RecursiveRwLockReadGuard, RecursiveRwLockWriteGuard};

use crate::screen::Picture;

pub(crate) struct Sheet {
    pub width: u32,
    pub height: u32,
    /// One thread can look at several pictures, and two of them can be the same.
    pixels: RecursiveRwLock<Pixels>,
    /// Draws the present picture on transparent pixels.
    again: Mutex<Option<Again>>,
    /// Changes when somebody has drawn.
    version: AtomicU64,
    /// How often somebody has looked at the pixels.
    looks: AtomicU64,
    /// Both numbers at the last call of [`pack_unused`](Sheet::pack_unused).
    before: Mutex<(u64, u64)>,
    covers: Mutex<Covers>,
}

/// What each row shows, for a screen that puts several pictures together.
struct Covers {
    rows: Arc<Vec<Cover>>,
    /// Rows that somebody has drawn since then.
    stale: Range<usize>,
}

pub(crate) type Again = Box<dyn Fn(&mut [u8]) + Send>;

/// Packed pixels that need more than this go completely when the picture can be drawn again.
const SMALL: usize = 64 << 10;

pub(crate) enum Pixels {
    Plain(Vec<u8>),
    Packed(Packed),
    /// Whoever needs them draws them again.
    Gone,
    /// The same with the memory of an older picture, which the new one covers.
    Old(Vec<u8>),
}

pub(crate) struct Packed {
    bytes: Box<[u8]>,
    looked: AtomicBool,
}

/// Pixels to look at. Premultiplied RGBA, rows from the top without gaps.
pub(crate) enum Look<'a> {
    Shared(RecursiveRwLockReadGuard<'a, Pixels>),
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
                // `Sheet::look` makes a copy in this case, or draws them.
                Pixels::Packed(_) | Pixels::Gone | Pixels::Old(_) => &[],
            },
        }
    }
}

impl From<Picture> for Sheet {
    fn from(picture: Picture) -> Self {
        Sheet::of(picture.width, picture.height, Pixels::Plain(picture.pixels))
    }
}

impl Sheet {
    fn of(width: u32, height: u32, pixels: Pixels) -> Self {
        let covers = Mutex::new(Covers { rows: Arc::default(), stale: 0..height as usize });
        let pixels = RecursiveRwLock::new(pixels);
        let (version, looks) = (AtomicU64::new(0), AtomicU64::new(0));
        let (again, before) = (Mutex::default(), Mutex::new((0, 0)));
        Sheet { width, height, pixels, again, version, looks, before, covers }
    }

    /// Transparent pixels.
    pub fn new(width: u32, height: u32) -> Self {
        Picture { width, height, pixels: vec![0; Self::bytes(width, height)] }.into()
    }

    /// Transparent pixels, for a picture that `again` can draw at any time.
    pub fn with_again(width: u32, height: u32, again: Again) -> Self {
        let sheet = Self::new(width, height);
        *sheet.again.lock() = Some(again);
        sheet
    }

    /// A sheet without memory, for a picture that comes with [`later`](Self::later).
    pub fn without_memory(width: u32, height: u32) -> Self {
        Self::of(width, height, Pixels::Gone)
    }

    /// Gives the sheet a new picture. `again` writes all of its pixels, and does it only when somebody looks.
    pub fn later(&self, again: Again) {
        let mut guard = self.pixels.write();
        *self.again.lock() = Some(again);
        *guard = match std::mem::replace(&mut *guard, Pixels::Gone) {
            Pixels::Plain(pixels) | Pixels::Old(pixels) => Pixels::Old(pixels),
            Pixels::Packed(_) | Pixels::Gone => Pixels::Gone,
        };
        self.version.fetch_add(1, Ordering::Release);
        self.note_drawn(0..self.height as usize);
    }

    /// The next picture comes with [`fill`](Self::fill), and nobody can draw it again.
    pub fn forget(&self) {
        *self.again.lock() = None;
    }

    /// Nobody can draw the picture again from now on.
    pub fn settle(&self) {
        if self.is_gone() {
            drop(self.open());
        }
        *self.again.lock() = None;
    }

    pub fn is_gone(&self) -> bool {
        matches!(&*self.pixels.read(), Pixels::Gone | Pixels::Old(_))
    }

    fn bytes(width: u32, height: u32) -> usize {
        width as usize * height as usize * 4
    }

    fn unpacked(&self, packed: &[u8]) -> Vec<u8> {
        let mut pixels = vec![0; Self::bytes(self.width, self.height)];
        let whole = bareapk_mem::unpack_words(packed, &mut pixels);
        debug_assert!(whole, "packed pixels come back");
        pixels
    }

    /// The present picture, for somebody who keeps it.
    pub fn copy(&self) -> Picture {
        Picture { width: self.width, height: self.height, pixels: self.look().to_vec() }
    }

    pub fn look(&self) -> Look<'_> {
        self.looks.fetch_add(1, Ordering::Relaxed);
        let guard = self.pixels.read();
        match &*guard {
            Pixels::Plain(_) => Look::Shared(guard),
            Pixels::Packed(packed) if !packed.looked.swap(true, Ordering::Relaxed) => {
                Look::Copy(self.unpacked(&packed.bytes))
            }
            Pixels::Packed(_) | Pixels::Gone | Pixels::Old(_) => {
                drop(guard);
                drop(self.open());
                // It can be packed again meanwhile, and then this is the first look.
                self.look()
            }
        }
    }

    /// Brings the pixels back. The picture stays the same.
    fn open(&self) -> RecursiveRwLockWriteGuard<'_, Pixels> {
        let mut guard = self.pixels.write();
        match &mut *guard {
            Pixels::Plain(_) => {}
            Pixels::Packed(packed) => *guard = Pixels::Plain(self.unpacked(&packed.bytes)),
            gone => {
                let mut pixels = match std::mem::replace(gone, Pixels::Gone) {
                    Pixels::Old(pixels) => pixels,
                    _ => vec![0; Self::bytes(self.width, self.height)],
                };
                if let Some(again) = &*self.again.lock() {
                    again(&mut pixels);
                }
                *guard = Pixels::Plain(pixels);
            }
        }
        guard
    }

    /// What each row shows.
    pub fn covers(&self, look: &Look<'_>) -> Arc<Vec<Cover>> {
        let mut covers = self.covers.lock();
        let stale = covers.stale.clone();
        // A copy does not keep others from drawing, so these rows can be newer than it.
        if matches!(look, Look::Shared(_)) {
            covers.stale = 0..0;
        }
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

    /// Whether the picture shows nothing. The window over a game is like that.
    pub fn is_empty(&self) -> bool {
        let is_empty = |rows: &[Cover]| rows.iter().all(|row| row.from == row.to);
        {
            let covers = self.covers.lock();
            if covers.stale.is_empty() {
                return is_empty(&covers.rows);
            }
        }
        is_empty(&self.covers(&self.look()))
    }

    fn note_drawn(&self, rows: Range<usize>) {
        let mut covers = self.covers.lock();
        if covers.stale.is_empty() {
            covers.stale = rows;
        } else if !rows.is_empty() {
            covers.stale = covers.stale.start.min(rows.start)..covers.stale.end.max(rows.end);
        }
    }

    /// Lets `f` change the pixels of an area. Nobody sees them before it is done.
    pub fn draw(&self, area: IRect, f: impl FnOnce(&mut [u8])) {
        if let Pixels::Plain(pixels) = &mut *self.open() {
            f(pixels);
            self.version.fetch_add(1, Ordering::Release);
            let row = |y: i32| y.clamp(0, self.height as i32) as usize;
            self.note_drawn(if area.is_empty() { 0..0 } else { row(area.top)..row(area.bottom) });
        }
    }

    /// Lets `f` write all of the pixels anew.
    pub fn fill(&self, f: impl FnOnce(&mut [u8])) {
        let mut guard = self.pixels.write();
        *guard = match std::mem::replace(&mut *guard, Pixels::Gone) {
            Pixels::Plain(pixels) | Pixels::Old(pixels) => Pixels::Plain(pixels),
            Pixels::Packed(_) | Pixels::Gone => Pixels::Plain(vec![0; Self::bytes(self.width, self.height)]),
        };
        if let Pixels::Plain(pixels) = &mut *guard {
            f(pixels);
            self.version.fetch_add(1, Ordering::Release);
            self.note_drawn(0..self.height as usize);
        }
    }

    /// Changes with the pixels.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// [Packs](Self::pack) the pixels when nobody has drawn them or looked at them since the last call. For an app that goes on
    /// with other pictures.
    pub fn pack_unused(&self) {
        let now = (self.version(), self.looks.load(Ordering::Relaxed));
        if std::mem::replace(&mut *self.before.lock(), now) == now {
            self.pack();
        }
    }

    /// Packs the pixels if that saves half of the memory, or drops them if they can be drawn again. For a time when nothing
    /// is drawn.
    pub fn pack(&self) {
        // Somebody who has the lock uses the picture.
        let Some(mut guard) = self.pixels.try_write() else { return };
        if let Pixels::Old(_) = &*guard {
            *guard = Pixels::Gone;
        }
        if let Pixels::Plain(pixels) = &*guard {
            let mut out = Vec::new();
            let can_go = self.again.lock().is_some();
            if bareapk_mem::pack_words(pixels, &mut out, if can_go { SMALL } else { pixels.len() / 2 }) {
                *guard = Pixels::Packed(Packed { bytes: out.into(), looked: AtomicBool::new(false) });
            } else if can_go {
                *guard = Pixels::Gone;
            }
        }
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
    fn a_picture_that_nobody_uses_is_packed_while_others_go_on() {
        let sheet = Sheet::new(200, 100);
        let all = IRect::new(0, 0, 200, 100);
        let is_packed = |sheet: &Sheet| matches!(&*sheet.pixels.read(), Pixels::Packed(_));
        assert!(sheet.is_empty());
        sheet.pack_unused();
        assert!(!is_packed(&sheet), "somebody has looked at it");
        sheet.pack_unused();
        // This needs no pixels, so they stay packed.
        assert!(sheet.is_empty() && sheet.is_empty() && is_packed(&sheet));
        sheet.draw(all, |p| p[4003] = 9);
        sheet.pack_unused();
        assert!(!is_packed(&sheet) && !sheet.is_empty());
        sheet.draw(all, |p| p.fill(0));
        assert!(sheet.is_empty());
    }

    #[test]
    fn a_later_picture_waits_for_somebody_who_looks() {
        let count = Arc::new(AtomicU64::new(0));
        let picture = |color: u8| -> Again {
            let count = count.clone();
            Box::new(move |pixels| {
                count.fetch_add(1, Ordering::Relaxed);
                pixels.fill(color);
            })
        };
        let sheet = Sheet::without_memory(4, 4);
        (1..=9).for_each(|color| sheet.later(picture(color)));
        assert_eq!((count.load(Ordering::Relaxed), sheet.version.load(Ordering::Relaxed)), (0, 9));
        assert_eq!((&*sheet.look(), &*sheet.look()), (&[9; 64][..], &[9; 64][..]));
        assert_eq!(count.load(Ordering::Relaxed), 1);
        // The next one takes the memory of this one, and a rest gives it back.
        let place = sheet.look().as_ptr();
        sheet.later(picture(10));
        assert_eq!((sheet.look()[63], sheet.look().as_ptr()), (10, place));
        sheet.later(picture(11));
        sheet.pack();
        assert!(matches!(&*sheet.pixels.read(), Pixels::Gone) && sheet.look()[0] == 11);
        sheet.later(picture(12));
        sheet.forget();
        sheet.fill(|pixels| pixels.fill(13));
        assert!(sheet.again.lock().is_none());
        assert_eq!(sheet.look()[..], [13; 64]);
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
        sheet.later(Box::new(|p| p.fill(0)));
        assert_eq!(covers(&sheet), [empty; 4]);
    }

    #[test]
    fn a_picture_that_can_be_drawn_again_goes() {
        let noise = |pixels: &mut [u8]| {
            let mut seed = 1u32;
            for p in pixels {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                *p = (seed >> 16) as u8;
            }
        };
        let sheet = Sheet::with_again(200, 200, Box::new(noise));
        sheet.pack();
        assert!(!sheet.is_gone(), "empty pixels pack well");
        sheet.draw(IRect::new(0, 0, 200, 200), noise);
        let before = sheet.look().to_vec();
        sheet.pack();
        assert!(sheet.is_gone());
        assert!(sheet.look()[..] == before[..]);
        sheet.pack();
        sheet.draw(IRect::new(0, 0, 1, 1), |p| p[0] ^= 1);
        assert_eq!((sheet.look()[0], sheet.look()[1]), (before[0] ^ 1, before[1]));
        sheet.pack();
        sheet.settle();
        assert!(sheet.look()[..] == before[..]);
        sheet.pack();
        assert!(!sheet.is_gone());
    }
}
