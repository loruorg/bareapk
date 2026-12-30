//! Which registers still matter at each step of a program.

use super::vm::{BANK, Code, Insn, Slot};

/// Registers that a child can read.
const ARGUMENTS: u16 = 8;

/// For each step, and for the end, the registers whose numbers somebody reads later.
pub(super) struct Live {
    /// Words of 64 bits for each step.
    words: usize,
    bits: Vec<u64>,
}

impl Live {
    pub fn of(code: &Code) -> Live {
        let n = code.insns.len();
        let words = code.registers.div_ceil(64).max(1);
        let mut live = Live { words, bits: vec![0; (n + 1) * words] };
        for r in &code.output {
            live.add(n, *r);
        }
        // What a loop needs comes in through its end, so the walk repeats until nothing is new.
        let mut row = vec![0u64; words];
        loop {
            let mut changed = false;
            for i in (0..n).rev() {
                let insn = &code.insns[i];
                let (next, jump) = match *insn {
                    Insn::Jump(to) => (to as usize, None),
                    Insn::JumpIfNone(_, to) | Insn::Repeat(_, to) => (i + 1, Some(to as usize)),
                    _ => (i + 1, None),
                };
                row.copy_from_slice(live.row(next.min(n)));
                if let Some(to) = jump {
                    row.iter_mut().zip(live.row(to.min(n))).for_each(|(a, b)| *a |= b);
                }
                let (to, from) = insn.touched();
                if let Some(to) = to {
                    set(&mut row, to, false);
                }
                from.into_iter().flatten().for_each(|r| set(&mut row, r, true));
                match *insn {
                    Insn::JumpIfNone(mask, _) => set(&mut row, mask, true),
                    Insn::Child { args, .. } => (args..args + ARGUMENTS).for_each(|r| set(&mut row, r, true)),
                    _ => {}
                }
                let old = &mut live.bits[i * words..][..words];
                if *old != row[..] {
                    old.copy_from_slice(&row);
                    changed = true;
                }
            }
            if !changed {
                return live;
            }
        }
    }

    fn row(&self, i: usize) -> &[u64] {
        &self.bits[i * self.words..][..self.words]
    }

    fn add(&mut self, i: usize, r: Slot) {
        set(&mut self.bits[i * self.words..][..self.words], r, true);
    }

    /// Whether somebody reads a register at step `i` or later, before it is written again.
    pub fn is_live(&self, i: usize, r: Slot) -> bool {
        self.row(i).get(r as usize / 64).is_some_and(|w| w >> (r % 64) & 1 != 0)
    }
}

/// Constants and numbers beyond the last register have no bit.
fn set(row: &mut [u64], r: Slot, on: bool) {
    if r & BANK != 0 {
        return;
    }
    if let Some(word) = row.get_mut(r as usize / 64) {
        let bit = 1 << (r % 64);
        *word = if on { *word | bit } else { *word & !bit };
    }
}
