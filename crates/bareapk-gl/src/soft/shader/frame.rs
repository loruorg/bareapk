//! What a running shader works on, and the functions that it calls.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::code::{Atomic, Call, LOOK_ARGUMENTS, Lanes, One, TRUE, Two};
use super::maths;
use crate::soft::sample::has_wide;

/// Memory that a shader reads or writes. It starts at a multiple of 4.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub at: *mut u8,
    /// Bytes.
    pub len: u64,
}

impl Part {
    pub const EMPTY: Self = Self { at: std::ptr::null_mut(), len: 0 };

    fn word(&self, at: u32) -> Option<&AtomicU32> {
        let at = u64::from(at & !3);
        if at + 4 > self.len {
            return None;
        }
        // SAFETY: whoever makes a part gives a range that lives as long as the frame, starts at a multiple of 4, and is only
        // used through atomic numbers or by compiled code meanwhile.
        Some(unsafe { AtomicU32::from_ptr(self.at.add(at as usize).cast()) })
    }

    pub fn load(&self, at: u32) -> u32 {
        self.word(at).map_or(0, |w| w.load(Relaxed))
    }

    pub fn store(&self, at: u32, value: u32) {
        if let Some(w) = self.word(at) {
            w.store(value, Relaxed);
        }
    }
}

/// The arguments of a question to a texture.
pub type Arguments = [Lanes; LOOK_ARGUMENTS];

/// Answers questions to textures and stores texels.
pub type Answer = extern "C" fn(*const (), *const Call, *const Arguments, *mut [Lanes; 4], *const Lanes);

/// Everything that four invocations of a shader need. Compiled code knows the places of the fields.
#[repr(C)]
pub struct Frame {
    pub inputs: *const Lanes,
    pub outputs: *mut Lanes,
    /// Memory of the four alone.
    pub memory: *mut Lanes,
    /// As many as there are numbers for buffers.
    pub buffers: *const Part,
    /// The questions of the shader.
    pub calls: *const Call,
    /// Whatever `answer` needs.
    pub pictures: *const (),
    pub answer: Answer,
    pub one: extern "C" fn(u32, *const Lanes, *mut Lanes),
    pub two: extern "C" fn(u32, *const Lanes, *const Lanes, *mut Lanes),
    pub load: extern "C" fn(*const Part, *const Lanes, *mut Lanes),
    pub store: extern "C" fn(*const Part, *const Lanes, *const Lanes, *const Lanes),
    pub atomic: extern "C" fn(*const Part, *const AtomicCall, *mut Lanes),
}

/// The arguments of an atomic step.
#[repr(C)]
pub struct AtomicCall {
    pub at: Lanes,
    pub value: Lanes,
    pub compare: Lanes,
    pub mask: Lanes,
    pub step: u32,
}

impl Frame {
    /// A frame whose pictures are never asked.
    pub fn new(
        inputs: *const Lanes,
        outputs: *mut Lanes,
        memory: *mut Lanes,
        buffers: *const Part,
        calls: *const Call,
    ) -> Self {
        Self {
            inputs,
            outputs,
            memory,
            buffers,
            calls,
            pictures: std::ptr::null(),
            answer: no_answer,
            one: if has_wide() { call_wide_one } else { call_one },
            two: call_two,
            load: call_load,
            store: call_store,
            atomic: call_atomic,
        }
    }
}

extern "C" fn no_answer(
    _: *const (),
    _: *const Call,
    _: *const Arguments,
    to: *mut [Lanes; 4],
    _: *const Lanes,
) {
    // SAFETY: the caller has room for the answer.
    unsafe { to.write([[0; 4]; 4]) };
}

/// The steps that compiled code calls. It has the place of a step in this list in an argument.
const ONES: [One; 27] = [
    One::Sin,
    One::Cos,
    One::Tan,
    One::Asin,
    One::Acos,
    One::Atan,
    One::Sinh,
    One::Cosh,
    One::Tanh,
    One::Asinh,
    One::Acosh,
    One::Atanh,
    One::Exp,
    One::Exp2,
    One::Log,
    One::Log2,
    One::CountOnes,
    One::ReverseBits,
    One::FirstLow,
    One::FirstHighInt,
    One::FirstHighUint,
    One::PackHalf,
    One::PackSnorm16,
    One::PackUnorm16,
    One::PackSnorm8,
    One::PackUnorm8,
    One::UnpackHalfLow,
];
const TWOS: [Two; 10] = [
    Two::ShiftLeft,
    Two::ShiftRightInt,
    Two::ShiftRightUint,
    Two::IDiv,
    Two::IRem,
    Two::UDiv,
    Two::URem,
    Two::Rem,
    Two::Pow,
    Two::Atan2,
];
const ATOMICS: [Atomic; 10] = [
    Atomic::Add,
    Atomic::And,
    Atomic::Or,
    Atomic::Xor,
    Atomic::IMin,
    Atomic::IMax,
    Atomic::UMin,
    Atomic::UMax,
    Atomic::Exchange,
    Atomic::CompareExchange,
];

/// The number of a step for the function `one` of a frame.
pub fn number_of_one(step: One) -> u32 {
    ONES.iter().position(|s| *s == step).unwrap_or(ONES.len()) as u32
}

/// The number of a step for the function `two` of a frame.
pub fn number_of_two(step: Two) -> u32 {
    TWOS.iter().position(|s| *s == step).unwrap_or(TWOS.len()) as u32
}

fn one_of(number: u32) -> One {
    ONES.get(number as usize).copied().unwrap_or(One::UnpackHalfHigh)
}

fn two_of(number: u32) -> Two {
    TWOS.get(number as usize).copied().unwrap_or(Two::Atan2)
}

extern "C" fn call_one(step: u32, a: *const Lanes, to: *mut Lanes) {
    // SAFETY: compiled code gives addresses of its own stack.
    unsafe { to.write(maths::one(one_of(step), &*a)) };
}

/// The same with wider vectors.
extern "C" fn call_wide_one(step: u32, a: *const Lanes, to: *mut Lanes) {
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn wide(step: One, a: &Lanes) -> Lanes {
        maths::any_one(step, a)
    }
    #[cfg(not(target_arch = "x86_64"))]
    unsafe fn wide(step: One, a: &Lanes) -> Lanes {
        maths::one(step, a)
    }
    // SAFETY: as above, and a frame has this function only when the processor has the instructions.
    unsafe { to.write(wide(one_of(step), &*a)) };
}

extern "C" fn call_two(step: u32, a: *const Lanes, b: *const Lanes, to: *mut Lanes) {
    // SAFETY: as above.
    unsafe { to.write(maths::two(two_of(step), &*a, &*b)) };
}

extern "C" fn call_load(part: *const Part, at: *const Lanes, to: *mut Lanes) {
    // SAFETY: as above, and the part is one of the frame.
    unsafe { to.write((*at).map(|at| (*part).load(at))) };
}

extern "C" fn call_store(part: *const Part, at: *const Lanes, from: *const Lanes, mask: *const Lanes) {
    // SAFETY: as above.
    let (part, at, from, mask) = unsafe { (&*part, &*at, &*from, &*mask) };
    store(part, at, from, mask);
}

pub fn store(part: &Part, at: &Lanes, from: &Lanes, mask: &Lanes) {
    for i in 0..4 {
        if mask[i] == TRUE {
            part.store(at[i], from[i]);
        }
    }
}

extern "C" fn call_atomic(part: *const Part, call: *const AtomicCall, to: *mut Lanes) {
    // SAFETY: as above.
    unsafe { to.write(atomic(&*part, &*call)) };
}

/// Changes one number after the other. The result is what was there before.
pub fn atomic(part: &Part, c: &AtomicCall) -> Lanes {
    let step = ATOMICS.into_iter().find(|s| *s as u32 == c.step).unwrap_or(Atomic::Exchange);
    std::array::from_fn(|i| {
        let Some(word) = part.word(c.at[i]).filter(|_| c.mask[i] == TRUE) else { return 0 };
        let v = c.value[i];
        let signed = |f: fn(i32, i32) -> i32| {
            let change = |old: u32| Some(f(old as i32, v as i32) as u32);
            word.try_update(Relaxed, Relaxed, change).unwrap_or_else(|old| old)
        };
        match step {
            Atomic::Add => word.fetch_add(v, Relaxed),
            Atomic::And => word.fetch_and(v, Relaxed),
            Atomic::Or => word.fetch_or(v, Relaxed),
            Atomic::Xor => word.fetch_xor(v, Relaxed),
            Atomic::IMin => signed(i32::min),
            Atomic::IMax => signed(i32::max),
            Atomic::UMin => word.fetch_min(v, Relaxed),
            Atomic::UMax => word.fetch_max(v, Relaxed),
            Atomic::Exchange => word.swap(v, Relaxed),
            Atomic::CompareExchange => {
                word.compare_exchange(c.compare[i], v, Relaxed, Relaxed).unwrap_or_else(|old| old)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_have_their_numbers() {
        for s in ONES {
            assert!(!s.is_plain() && one_of(number_of_one(s)) == s);
        }
        for s in TWOS {
            assert!(!s.is_plain() && two_of(number_of_two(s)) == s);
        }
        assert_eq!(one_of(number_of_one(One::UnpackHalfHigh)), One::UnpackHalfHigh);
        assert_eq!(ONES.len() + 1, One::UnpackHalfHigh as usize - One::Sin as usize + 1);
        assert_eq!(TWOS.len(), Two::Atan2 as usize - Two::ShiftLeft as usize + 1);
    }

    #[test]
    fn memory_ends_where_it_ends() {
        let mut words = [1u32, 2, 3];
        let part = Part { at: words.as_mut_ptr().cast(), len: 12 };
        assert_eq!((part.load(8), part.load(12), part.load(u32::MAX), Part::EMPTY.load(0)), (3, 0, 0, 0));
        part.store(100, 9);
        let call = AtomicCall {
            at: [4, 4, 4, 400],
            value: [5; 4],
            compare: [0; 4],
            mask: [TRUE, 0, TRUE, TRUE],
            step: Atomic::Add as u32,
        };
        assert_eq!(atomic(&part, &call), [2, 0, 7, 0]);
        assert_eq!(words, [1, 12, 3]);
    }
}
