//! Calculations without a number as their result, such as zero divided by zero.
//!
//! x86-64 gives another NaN for them than arm64. So they stop translated code with a signal, and the interpreter does them.
//! In a loop that costs far more than the calculation. An instruction that stops again and again gets a new translation, which
//! looks at the operands and calls the interpreter without a signal.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use super::super::region::Region;
use super::Code;

/// After so many signals, a new translation is the cheaper way.
const OFTEN: u32 = 32;

#[derive(Default)]
pub struct Invalid {
    /// Signals by the address of their instruction.
    counts: Mutex<HashMap<u64, u32>>,
    /// Every instruction has had enough of them. Only tests want that.
    everywhere: AtomicBool,
}

impl Code {
    /// Notes a signal of the instruction at `pc`, whose code lies at `place`.
    pub fn note_invalid(&self, pc: u64, place: u64) {
        let count = {
            let mut counts = self.invalid.counts.lock();
            let count = counts.entry(pc).or_default();
            *count = count.saturating_add(1);
            *count
        };
        if count == OFTEN {
            self.invalidate(place..place + 1);
        }
    }

    /// Gives all calculations the form without signals from now on. For tests.
    pub fn expect_invalid(&self) {
        self.invalid.everywhere.store(true, Ordering::Relaxed);
    }

    /// Notes in a region which instructions need that form.
    pub(super) fn mark_invalid(&self, region: &mut Region) {
        if self.invalid.everywhere.load(Ordering::Relaxed) {
            region.invalid = vec![true; region.pcs.len()];
            return;
        }
        let counts = self.invalid.counts.lock();
        let is_often = |pc: &u64| counts.get(pc).is_some_and(|n| *n >= OFTEN);
        if !counts.is_empty() && region.pcs.iter().any(is_often) {
            region.invalid = region.pcs.iter().map(is_often).collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Abi;
    use crate::a64::cpu::{Cpu, Stop};
    use crate::a64::engine::{Engine, How, Shared};

    #[test]
    fn a_loop_without_numbers_stops_signaling() {
        // fdiv d0, d1, d2; fadd v3.2d, v4.2d, v5.2d; subs x0, x0, #1; b.ne back; brk #7
        let code: Vec<u32> = vec![0x1e62_1820, 0x4e65_d483, 0xf100_0400, 0x54ff_ffa1, 0xd420_00e0];
        let start = code.as_ptr() as u64;
        let (shared, mut engine) = (Shared::new(0..0, Abi::Arm64, How::Best), Engine::default());
        if !shared.translates() {
            return eprintln!("SKIPPED: this processor cannot run translated code");
        }
        let infinity = f64::INFINITY.to_bits() as u128;
        for zero in [0, 1 << 63] {
            let mut cpu = Cpu::default();
            (cpu.pc, cpu.x[0]) = (start, 5000);
            (cpu.v[1], cpu.v[2]) = (zero, 0);
            (cpu.v[4], cpu.v[5]) = (infinity << 64 | infinity, (infinity | 1 << 63) << 64 | 1 << 62);
            engine.heat(&shared, &cpu, start);
            let stop = loop {
                match engine.run(&mut cpu, &shared, 1 << 20, &|_| true) {
                    Ok(Stop::Budget) => {}
                    other => break other,
                }
            };
            assert!(matches!(stop, Ok(Stop::Break(7))), "{stop:?}");
            // The NaN of arm64 has no sign.
            let nan = 0x7ff8_0000_0000_0000;
            assert_eq!((cpu.v[0], cpu.v[3]), (nan, nan << 64 | infinity));
            let counts = shared.keeper().invalid.counts.lock();
            let (division, sum) = (counts[&start], counts[&(start + 4)]);
            assert!(division == OFTEN && sum == OFTEN, "{division} and {sum} signals");
        }
    }
}
