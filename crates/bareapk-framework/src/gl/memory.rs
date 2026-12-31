//! The memory of the app as OpenGL sees it.

use bareapk_gl::api::{Lent, Memory, Stop};
use bareapk_os::{fault, user};

/// Longer texts of shaders are no texts.
const LONGEST_TEXT: usize = 1 << 24;

/// Memory of the app for calls from Java. Every address may be wrong.
pub(super) struct JavaMemory;

impl Memory for JavaMemory {
    fn read(&self, at: u64, len: usize) -> Option<&[u8]> {
        user::input(at, len as u64).ok().filter(|b| b.len() == len)
    }

    fn write(&self, at: u64, bytes: &[u8]) -> Option<()> {
        user::write_bytes(at, bytes).ok()
    }

    fn text(&self, at: u64) -> Option<Vec<u8>> {
        fault::copy_text(user::host(at) as usize, LONGEST_TEXT).ok()
    }

    fn word(&self) -> usize {
        8
    }

    /// Java sees all memory of this program.
    fn lend(&self, _: &[u8]) -> Result<Option<Box<dyn Lent>>, Stop> {
        Ok(None)
    }
}
