//! The picture of a layer. One thread draws into it, others read it, and it is packed while nothing changes.

use std::ops::Deref;
use std::sync::Arc;

use parking_lot::{RwLock, RwLockReadGuard};

use crate::screen::Picture;

pub(crate) struct Sheet {
    pub width: u32,
    pub height: u32,
    pixels: RwLock<Pixels>,
}

pub(crate) enum Pixels {
    Plain(Vec<u8>),
    Packed(Box<[u8]>),
}

/// Pixels to look at. Premultiplied RGBA, rows from the top without gaps.
pub(crate) enum Look<'a> {
    Shared(RwLockReadGuard<'a, Pixels>),
    /// The picture stays packed, because a look does not mean that it changes soon.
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
        Sheet { width, height, pixels: RwLock::new(Pixels::Plain(pixels)) }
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
        let guard = self.pixels.read();
        match &*guard {
            Pixels::Plain(_) => Look::Shared(guard),
            Pixels::Packed(packed) => Look::Copy(self.unpacked(packed)),
        }
    }

    /// Lets `f` change the pixels. Nobody sees them before it is done.
    pub fn draw(&self, f: impl FnOnce(&mut [u8])) {
        let mut guard = self.pixels.write();
        if let Pixels::Packed(packed) = &*guard {
            *guard = Pixels::Plain(self.unpacked(packed));
        }
        if let Pixels::Plain(pixels) = &mut *guard {
            f(pixels);
        }
    }

    /// Packs the pixels if that saves half of the memory. For a time when nothing is drawn.
    pub fn pack(&self) {
        // Somebody who has the lock uses the picture.
        let Some(mut guard) = self.pixels.try_write() else { return };
        if let Pixels::Plain(pixels) = &*guard {
            let mut out = Vec::new();
            if bareapk_mem::pack(pixels, &mut out, pixels.len() / 2) {
                *guard = Pixels::Packed(out.into());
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
        sheet.draw(|p| p[4000..9000].fill(200));
        let before = sheet.look().to_vec();
        sheet.pack();
        assert!(matches!(&*sheet.pixels.read(), Pixels::Packed(p) if p.len() < 1000));
        assert!(sheet.look()[..] == before[..]);
        assert!(matches!(&*sheet.pixels.read(), Pixels::Packed(_)), "a look changes nothing");
        sheet.draw(|p| p[0] = 1);
        let after = sheet.look();
        assert_eq!((after[0], &after[1..]), (1, &before[1..]));
    }
}
