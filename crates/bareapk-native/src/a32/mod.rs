//! Guest processors for 32-bit Arm programs: A32 and T32 code with VFPv4 and NEON.
//!
//! Each instruction becomes some instructions of arm64 that do the same, see [`expand`], and those run like the code of arm64
//! guests, see [`front`](crate::front).

mod arithmetic;
mod arm;
mod copies;
pub mod division;
pub mod expand;
pub mod helpers;
mod lanes;
pub mod op;
pub(crate) mod rare;
mod thumb;
mod vector;

use crate::front::{self, Edges, Items};
use expand::reg;
use op::{Line, Op, flag, flags_of_condition};
use thumb::Then;

impl front::Line for Line {
    const TEMPORARY: (u32, u32) = {
        let mut general = 1 << reg::NEXT;
        let mut i = 0;
        while i < reg::T.len() {
            general |= 1 << reg::T[i];
            i += 1;
        }
        (general, u32::MAX << reg::V)
    };
    const FLAGS: u8 = flag::ALL;
    const LONGEST: u64 = 4;

    fn place(base: u64, at: u64) -> u64 {
        base + (at as u32 & !1) as u64
    }

    unsafe fn read(base: u64, at: u64) -> Line {
        let pc = at as u32;
        let place = Self::place(base, at) as usize as *const u16;
        if pc & 1 == 0 {
            // SAFETY: as the caller promises.
            return arm::decode(unsafe { place.cast::<u32>().read_unaligned() }, pc);
        }
        // SAFETY: as above.
        let first = unsafe { place.read_unaligned() };
        let second = if thumb::is_long(first) {
            // SAFETY: as above.
            unsafe { place.add(1).read_unaligned() }
        } else {
            0
        };
        thumb::decode(first, second, pc, &mut Then::new((at >> 32) as u8))
    }

    fn at(&self) -> u64 {
        self.key()
    }

    fn next(&self) -> u64 {
        self.next_key()
    }

    fn edges(&self) -> Edges {
        let on = Some(self.next_key());
        let otherwise = if self.cond < 14 { on } else { None };
        // Compilers move a comparison that several functions share into a small function, and the caller reads its flags.
        let edges = Edges { unknown: flag::ALL, ..Edges::default() };
        match self.op {
            Op::Branch { to, link } => {
                Edges { jump: Some(to.into()), call: link.is_some(), next: otherwise, ..edges }
            }
            Op::BranchZero { to, .. } => Edges { jump: Some(to.into()), next: on, ..edges },
            op if op.ends_block() => Edges { next: otherwise, ..edges },
            _ => Edges { next: on, ..edges },
        }
    }

    fn flags(&self) -> (u8, u8) {
        let (reads, writes) = self.op.flags();
        if self.cond < 14 { (reads | flags_of_condition(self.cond), 0) } else { (reads, writes) }
    }

    fn expand(lines: &[Line], live: &[u8], _taken: &[u8], _loose: &dyn Fn(u64) -> bool) -> Items {
        expand::expand(lines, live)
    }
}
