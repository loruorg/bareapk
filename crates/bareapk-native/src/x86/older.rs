//! What programs for Android use of the older unit for floating point numbers. No type of C has its numbers with 80 bits
//! there, but the functions for rounding and errors know its control word and its status, and those for numbers with 128
//! bits divide one by three in it, to note that a result is not exact.

use super::decode::{Inst, Rm};
use super::expand::{RAX, reg::MM};
use super::memory::{Place, address, load, store, write};
use super::state;
use crate::cpu::{Cpu, Stop};

/// The one number that the unit can have here. The first one goes into the last register.
const NUMBER: usize = MM as usize + 7;
/// Bits of the status.
const INVALID: u16 = 1;
const BY_ZERO: u16 = 4;
const INEXACT: u16 = 32;

pub fn run(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    // The control word, the status and a mark for eight empty registers, each in a word of 32 bits, then four zeros.
    const ENVIRONMENT: u64 = 28;
    let memory = |c: &Cpu| match i.rm {
        Rm::Mem(m) => Some(address(c, i, m)),
        Rm::Reg(_) => None,
    };
    match (i.code, i.group(), memory(c)) {
        // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
        (0xd9, 5, Some(at)) => state::set_old_control(c, unsafe { load(at, 1) } as u16),
        // SAFETY: as above.
        (0xd9, 7, Some(at)) => unsafe { store(at, 1, state::old_control(c) as u64) },
        // SAFETY: as above.
        (0xdd, 7, Some(at)) => unsafe { store(at, 1, state::old_status(c) as u64) },
        (0xd9, 6, Some(at)) => {
            for k in (0..ENVIRONMENT).step_by(4) {
                let v = match k {
                    0 => 0xffff_0000 | state::old_control(c) as u64,
                    4 => 0xffff_0000 | state::old_status(c) as u64,
                    8 => 0xffff_ffff,
                    _ => 0,
                };
                // SAFETY: as above.
                unsafe { store(at + k, 2, v) };
            }
        }
        (0xd9, 4, Some(at)) => {
            // SAFETY: as above.
            let (control, status) = unsafe { (load(at, 1), load(at + 4, 1)) };
            state::set_old_control(c, control as u16);
            state::set_old_status(c, status as u16);
        }
        // `fnstsw ax`.
        (0xdf, 4, None) => {
            let status = state::old_status(c);
            write(c, Place::Reg(RAX), 1, status as u64);
        }
        // `fnclex` and `fninit`.
        (0xdb, 4, None) => {
            if i.rm == Rm::Reg(3) {
                state::set_old_control(c, state::OLD_CONTROL);
            }
            state::set_old_status(c, 0);
        }
        // `fld1`, `fdivs` and `fstp st(0)`.
        (0xd9, 5, None) if i.rm == Rm::Reg(0) => c.v[NUMBER] = 1f64.to_bits() as u128,
        (0xd8, 6, Some(at)) => {
            // SAFETY: as above.
            let by = f32::from_bits(unsafe { load(at, 2) } as u32) as f64;
            let (quotient, error) = divide(f64::from_bits(c.v[NUMBER] as u64), by);
            c.v[NUMBER] = quotient.to_bits() as u128;
            let status = state::old_status(c);
            state::set_old_status(c, status | error);
        }
        (0xdd, 3, None) if i.rm == Rm::Reg(0) => {}
        _ => return Some(Stop::Undefined),
    }
    None
}

/// The quotient, and the bits of the status for what went wrong.
fn divide(a: f64, b: f64) -> (f64, u16) {
    let q = a / b;
    let error = if q.is_nan() {
        if a.is_nan() || b.is_nan() { 0 } else { INVALID }
    } else if b == 0.0 && a.is_finite() {
        BY_ZERO
    } else if q.is_finite() && b.is_finite() && q.mul_add(b, -a) != 0.0 {
        INEXACT
    } else {
        0
    };
    (q, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_of_quotients() {
        assert_eq!(divide(1.0, 3.0), (1.0 / 3.0, INEXACT));
        assert_eq!(divide(1.0, 4.0), (0.25, 0));
        assert_eq!(divide(1.0, 0.0), (f64::INFINITY, BY_ZERO));
        assert_eq!(divide(0.0, 0.0).1, INVALID);
        assert_eq!(divide(1.0, f64::INFINITY), (0.0, 0));
    }
}
