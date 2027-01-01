//! Nothing is packed in a browser. Pages have no protection there, so nobody would notice who uses what is packed.

use std::convert::Infallible;
use std::fs::File;
use std::sync::Arc;

/// See the other systems.
pub const COMES_ALONE: bool = false;

/// Parts of the memory that are packed together. There is none.
pub struct Cold(Infallible);

/// None, because nothing is packed.
pub fn bytes_back() -> usize {
    0
}

/// What a fault was about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Touch {
    Closed,
    Packed,
    Late,
    Done,
}

/// Parts of a file that are private memory.
pub struct Mapped {
    pub file: Option<Arc<File>>,
    /// The address of each part, its length, and its place in the file.
    pub parts: Vec<(usize, usize, u64)>,
}

/// What to pack.
pub struct Contents<'a> {
    /// Start and length of each part.
    pub parts: Vec<(usize, usize)>,
    /// Which pages come from files.
    pub mapped: &'a [Mapped],
    /// Start and length of bytes that nobody needs, in order.
    pub dead: &'a [(usize, usize)],
}

impl Cold {
    /// Whether sessions pack their memory on this system.
    pub const WORKS: bool = false;

    pub fn new() -> Option<Cold> {
        None
    }

    pub fn is_closed(&self) -> bool {
        match self.0 {}
    }

    /// # Safety
    /// Nobody can call it.
    pub unsafe fn close(&self, _: Contents<'_>) -> Option<(usize, usize)> {
        match self.0 {}
    }

    /// # Safety
    /// Nobody can call it.
    pub unsafe fn pack(
        &self,
        _: &Contents<'_>,
        _: (usize, usize),
        _: impl FnOnce() -> bool,
    ) -> Option<(usize, usize)> {
        match self.0 {}
    }

    pub fn let_go(&self, _start: usize, _len: usize) {
        match self.0 {}
    }

    pub fn open(&self) {
        match self.0 {}
    }

    pub fn bring_back(&self, _start: usize, _len: usize) {
        match self.0 {}
    }

    pub fn packed(&self) -> Vec<(usize, usize)> {
        match self.0 {}
    }

    pub fn squeeze(&self) -> (usize, usize) {
        match self.0 {}
    }

    pub fn forget(&self) {
        match self.0 {}
    }
}

/// Where the changed pages lie. Nobody can tell.
pub fn changed_places(_: &[(usize, usize)]) -> Vec<(usize, usize)> {
    Vec::new()
}

/// Nothing is packed.
pub fn bring_back(_start: usize, _len: usize) {}

/// There are no faults.
pub fn on_fault(_address: usize) -> Option<Touch> {
    None
}

/// All pages stay in memory.
///
/// # Safety
/// As on the other systems.
pub unsafe fn release_unchanged(_: &[(usize, usize)]) {}
