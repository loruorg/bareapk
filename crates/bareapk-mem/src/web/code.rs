//! Machine code that this process makes. A browser runs none.

use std::convert::Infallible;
use std::io;

#[derive(Debug)]
pub struct Code(Infallible);

impl Code {
    pub fn new(_: &[u8]) -> io::Result<Code> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn address(&self, _offset: usize) -> *const u8 {
        match self.0 {}
    }
}

pub fn writable(f: impl FnOnce()) {
    f();
}

/// # Safety
/// The range belongs to the caller.
pub unsafe fn publish_code(_at: *const u8, _len: usize) {}
