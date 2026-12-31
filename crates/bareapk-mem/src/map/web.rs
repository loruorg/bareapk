//! The one memory of a program in a browser.

use super::Mapping;
use crate::pages::PAGE;

/// All of the memory. Nobody can tell which pages of it were used.
pub fn mappings() -> Vec<Mapping> {
    let size = std::arch::wasm32::memory_size::<0>() * PAGE;
    let all = size as u64;
    vec![Mapping { size, resident: all, dirty: all, promised: all, ..Mapping::default() }]
}

/// Start and length of the memory in a range that can be read and written, which is all of it.
pub fn writable_parts(start: usize, len: usize) -> Vec<(usize, usize)> {
    vec![(start, len)]
}
