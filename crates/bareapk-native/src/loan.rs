//! Memory of the host that guest code can read for some time: texts, names and small structures.
//!
//! For a guest with 64 bits every address is good. One with 32 bits needs an address in its window, so there is an allocator
//! for small blocks there. Blocks have sizes that are powers of two, and a free one goes to the next that wants its size.

use std::sync::{Arc, Weak};

use bareapk_os::abi::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_READ, PROT_WRITE};
use bareapk_os::{Os, Result};
use parking_lot::Mutex;

use crate::process::Process;
use crate::user;

/// Memory that is asked for at once.
const CHUNK: usize = 1 << 16;
/// The logarithms of the smallest block and of the largest one. Larger memory comes from the system.
const LEAST: usize = 4;
const MOST: usize = 14;

/// Free blocks in the window, by the logarithm of their size.
#[derive(Default)]
pub(crate) struct Pool(Mutex<[Vec<usize>; MOST + 1]>);

fn map(os: &Os, len: usize) -> Result<usize> {
    // SAFETY: a new mapping changes nothing that exists.
    unsafe { os.mmap(0, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) }
}

/// The class of a block for this many bytes. `None` when it is too large.
fn class(len: usize) -> Option<usize> {
    let c = (len.max(1).next_power_of_two().trailing_zeros() as usize).max(LEAST);
    (c <= MOST).then_some(c)
}

impl Pool {
    fn take(&self, os: &Os, len: usize) -> Result<usize> {
        let Some(c) = class(len) else { return map(os, len) };
        let mut free = self.0.lock();
        if let Some(at) = free[c].pop() {
            return Ok(at);
        }
        let start = map(os, CHUNK)?;
        os.memory().set_name(start, CHUNK, "[anon:lent]");
        let mut all = (start..start + CHUNK).step_by(1 << c).rev();
        free[c].extend(&mut all);
        // The chunk has at least four blocks.
        Ok(free[c].pop().unwrap_or(start))
    }

    fn give(&self, os: &Os, at: usize, len: usize) {
        match class(len) {
            Some(c) => self.0.lock()[c].push(at),
            // SAFETY: the memory came from `map`, and whoever gives it back uses it no more.
            None => drop(unsafe { os.munmap(at, len) }),
        }
    }
}

/// Bytes that guest code can read until this is dropped.
pub struct Loan(Kind);

enum Kind {
    Own(Box<[u8]>),
    /// Functions of the host keep loans, and the process keeps those functions. So a loan does not keep the process.
    Window {
        process: Weak<Process>,
        at: usize,
        len: usize,
    },
}

impl Loan {
    /// How many bytes it has.
    pub fn size(&self) -> usize {
        match &self.0 {
            Kind::Own(b) => b.len(),
            Kind::Window { len, .. } => *len,
        }
    }

    /// The bytes as they are now. Guest code can change them.
    pub fn read(&self) -> Result<Vec<u8>> {
        user::read_bytes(self.address(), self.size())
    }

    /// The address, as one of this program. The guest gets it like every address, see [`Thread::give`](crate::Thread::give).
    pub fn address(&self) -> u64 {
        match &self.0 {
            Kind::Own(b) => b.as_ptr() as u64,
            Kind::Window { at, .. } => *at as u64,
        }
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        if let Kind::Window { process, at, len } = &self.0 {
            // The memory of a process that is gone went with it.
            if let Some(process) = process.upgrade() {
                process.pool.give(process.os(), *at, *len);
            }
        }
    }
}

impl Process {
    /// Makes a copy of some bytes that guest code can read.
    pub fn lend(self: &Arc<Process>, bytes: Vec<u8>) -> Result<Loan> {
        if self.abi().is_wide() {
            return Ok(Loan(Kind::Own(bytes.into())));
        }
        let at = self.pool.take(self.os(), bytes.len())?;
        // SAFETY: the block has room for the bytes, and nobody else has it.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
        Ok(Loan(Kind::Window { process: Arc::downgrade(self), at, len: bytes.len() }))
    }

    /// The same for a text, with a zero at its end.
    pub fn lend_text(self: &Arc<Process>, text: &str) -> Result<Loan> {
        self.lend([text.as_bytes(), &[0]].concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_have_classes() {
        assert_eq!([0, 1, 16, 17, 16384].map(class), [Some(4), Some(4), Some(4), Some(5), Some(14)]);
        assert_eq!(class(16385), None);
    }
}
