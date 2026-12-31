//! Memory pages in a browser. The program has one memory that only grows. All of it can be used, and nobody takes it back.

/// The unit in which the memory grows.
pub const PAGE: usize = 1 << 16;

pub fn page_size() -> usize {
    PAGE
}

/// False: the pages come with their first use.
pub fn populate(_start: usize, _len: usize) -> bool {
    false
}

/// Nothing to do, see [`populate`].
pub fn populate_new(_bytes: &mut [u8]) {}
