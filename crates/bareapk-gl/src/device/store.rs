//! Memory of pictures and buffers. It is packed while nobody draws, because most pictures of a user interface have large even
//! areas.

use std::alloc::{Layout, handle_alloc_error};

use super::Pages;

/// Less than this is not worth the time.
const SMALL: usize = 1 << 14;

#[derive(Default)]
pub struct Store {
    /// Empty while the bytes are packed.
    pages: Pages,
    packed: Option<Box<[u8]>>,
    len: usize,
}

impl Store {
    pub fn new(len: usize) -> Option<Self> {
        Some(Self { pages: Pages::new(len)?, packed: None, len })
    }

    /// All bytes, when the store is open.
    pub fn bytes(&self) -> &[u8] {
        self.pages.bytes()
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        self.pages.bytes_mut()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_open(&self) -> bool {
        self.packed.is_none()
    }

    /// Makes all bytes zero, which needs no memory until somebody writes.
    pub fn clear(&mut self) {
        if let Some(new) = Self::new(self.len) {
            *self = new;
        }
    }

    /// Packs the bytes if that saves half of the memory.
    pub fn pack(&mut self) {
        let mut out = Vec::new();
        let bytes = self.pages.bytes();
        if bytes.len() >= SMALL && bareapk_mem::pack_words(bytes, &mut out, bytes.len() / 2) {
            (self.packed, self.pages) = (Some(out.into()), Pages::default());
        }
    }

    pub fn open(&mut self) {
        let Some(packed) = self.packed.take() else { return };
        let Some(mut pages) = Pages::new(self.len) else {
            handle_alloc_error(Layout::array::<u8>(self.len).unwrap_or(Layout::new::<u8>()));
        };
        let whole = bareapk_mem::unpack_words(&packed, pages.bytes_mut());
        debug_assert!(whole, "packed bytes come back");
        self.pages = pages;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_come_back() {
        let mut store = Store::new(100_000).unwrap();
        store.bytes_mut()[5000..9000].fill(7);
        let before = store.bytes().to_vec();
        store.pack();
        assert!(!store.is_open() && store.bytes().is_empty());
        store.open();
        assert!(store.is_open() && store.bytes() == before);
        store.pack();
        store.clear();
        assert!(store.is_open() && store.bytes() == vec![0; 100_000]);
        let mut noise = 1u32;
        for b in store.bytes_mut() {
            noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *b = (noise >> 16) as u8;
        }
        store.pack();
        assert!(store.is_open(), "noise stays as it is");
    }
}
