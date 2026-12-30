//! Machine code for the straight parts of a program. A part works on four pixels at a time and keeps their numbers in
//! registers of the processor. Loops, jumps, children and functions like the sine stay with the interpreter, which goes from
//! part to part. The numbers are the same as without machine code.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use super::vm::Code;
use crate::raster::lanes::Lanes;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod translate;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(super) use translate::compile;

/// The parts of one program.
#[derive(Debug)]
pub struct Machine {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    code: bareapk_mem::Code,
    /// Where each part starts.
    starts: Vec<u32>,
    /// Registers and constants that the parts use.
    registers: usize,
    bank: usize,
}

#[cfg(target_arch = "x86_64")]
type Part = unsafe extern "sysv64" fn(*mut Lanes, *const Lanes);
#[cfg(target_arch = "aarch64")]
type Part = unsafe extern "C" fn(*mut Lanes, *const Lanes);

impl Machine {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub fn run(&self, part: u16, regs: &mut [Lanes], bank: &[Lanes]) {
        assert!(regs.len() >= self.registers && bank.len() >= self.bank, "the program has more numbers");
        let start = self.code.address(self.starts[part as usize] as usize);
        // SAFETY: a part starts here, and it was made for this type of function. It reads and writes only the registers and
        // constants that were counted above, for all pixels of a block.
        unsafe {
            let part = std::mem::transmute::<*const u8, Part>(start);
            part(regs.as_mut_ptr(), bank.as_ptr());
        }
    }

    /// No program gets machine code on this processor.
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn run(&self, _: u16, _: &mut [Lanes], _: &[Lanes]) {}
}

/// Counts how often a program runs. One that runs often gets machine code, which a thread makes meanwhile.
#[derive(Debug, Default)]
pub(super) struct Warm {
    runs: AtomicU32,
    /// Empty until the thread is ready, and None when there will be no machine code.
    made: Arc<OnceLock<Option<Code>>>,
}

impl Warm {
    /// The code to run now: `slow` or the one with its machine code.
    pub fn code<'a>(&'a self, slow: &'a Code, bank: usize) -> &'a Code {
        /// Blocks of pixels. Before that, machine code costs more than it gives.
        const WARM: u32 = 4096;
        if let Some(made) = self.made.get() {
            return made.as_ref().unwrap_or(slow);
        }
        if self.runs.fetch_add(1, Relaxed) == WARM {
            self.start(slow, bank);
        }
        slow
    }

    /// Makes the machine code at once, for tests that compare both ways.
    #[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn finish(&self, slow: &Code, bank: usize) {
        let _ = self.made.set(compile(slow, bank));
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn start(&self, slow: &Code, bank: usize) {
        /// Cranelift walks through a program by recursion.
        const STACK: usize = 16 << 20;
        let (made, slow) = (self.made.clone(), slow.clone());
        let work = move || drop(made.set(compile(&slow, bank)));
        if bareapk_mem::spawn("shader", STACK, work).is_err() {
            // Without the thread the interpreter goes on.
            let _ = self.made.set(None);
        }
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    fn start(&self, _: &Code, _: usize) {
        let _ = self.made.set(None);
    }
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;
