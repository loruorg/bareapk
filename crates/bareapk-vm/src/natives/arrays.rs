//! Loops over arrays in `java.util.Arrays` that processors can do with many elements at once. The Java code for them works
//! too, one element after the other.

use super::unsafe_::place;
use crate::object::{JavaType, Ref};
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    macro_rules! fill {
        ($($t:ty, $all:literal, $part:literal;)*) => {
            reg.class("java/util/Arrays")$(
                .replace("fill", $all, |env: &Env, array: Ref, v: $t| {
                    let len = length(env, array)?;
                    fill(env, array, 0, len, v)
                })
                .replace("fill", $part, |env: &Env, array: Ref, from: i32, to: i32, v: $t| {
                    let len = length(env, array)?;
                    check(env, len, from, to)?;
                    fill(env, array, from, to - from, v)
                })
            )*;
        };
    }
    fill! {
        bool, "([ZZ)V", "([ZIIZ)V";
        i8, "([BB)V", "([BIIB)V";
        i16, "([SS)V", "([SIIS)V";
        u16, "([CC)V", "([CIIC)V";
        i32, "([II)V", "([IIII)V";
        i64, "([JJ)V", "([JIIJ)V";
        f32, "([FF)V", "([FIIF)V";
        f64, "([DD)V", "([DIID)V";
    }
    reg.class("jdk/internal/util/ArraysSupport").replace(
        "vectorizedMismatch",
        "(Ljava/lang/Object;JLjava/lang/Object;JII)I",
        mismatch,
    );
}

fn length(env: &Env, array: Ref) -> Result<i32, Thrown> {
    if array.is_null() {
        return Err(env.throw_null("Attempt to get length of null array"));
    }
    Ok(env.array_len(array) as i32)
}

/// The same exceptions as `Arrays.rangeCheck`.
fn check(env: &Env, len: i32, from: i32, to: i32) -> Result<(), Thrown> {
    if from > to {
        let text = format!("fromIndex({from}) > toIndex({to})");
        return Err(env.throw("java/lang/IllegalArgumentException", &text));
    }
    let outside = [(from < 0, from), (to > len, to)].into_iter().find(|o| o.0);
    outside.map_or(Ok(()), |(_, at)| {
        let text = format!("Array index out of range: {at}");
        Err(env.throw("java/lang/ArrayIndexOutOfBoundsException", &text))
    })
}

fn fill<T: JavaType>(env: &Env, array: Ref, from: i32, count: i32, v: T) -> Result<(), Thrown> {
    let part = env.array_range::<T>(array, from, count)?;
    // SAFETY: the range is in the array. Other threads that look at it see old or new elements, because each has its own
    // place and is written as a whole by the instructions that a compiler uses for this.
    unsafe { std::slice::from_raw_parts_mut(part.as_ptr(), part.len()) }.fill(v);
    Ok(())
}

/// The first place where two ranges differ, in elements. If there is none, the result is negative and tells how many
/// elements at the end nobody has compared: `!count`. Java code compares those.
fn mismatch(env: &Env, a: Ref, a_at: i64, b: Ref, b_at: i64, len: i32, shift: i32) -> i32 {
    /// Bytes that are compared at once.
    const PART: usize = 32;
    let (shift, len) = (shift as u32 & 3, len.max(0) as usize);
    // The Java code compares eight bytes at a time, and then four if elements are smaller.
    let mut rest = len & ((8 >> shift) - 1);
    if shift < 2 && rest >= 4 >> shift {
        rest -= 4 >> shift;
    }
    let bytes = (len - rest) << shift;
    // SAFETY: the callers check that both places have `len` elements, in arrays or in buffers outside of the heap. What
    // other threads change meanwhile counts with its old or its new bytes.
    let (a, b) = unsafe {
        let part = |o, at| std::slice::from_raw_parts(place(env, o, at).cast_const(), bytes);
        (part(a, a_at), part(b, b_at))
    };
    let equal = a.chunks(PART).zip(b.chunks(PART)).take_while(|(x, y)| x == y).count() * PART;
    let differs = || a.get(equal..)?.iter().zip(b.get(equal..)?).position(|(x, y)| x != y);
    differs().map_or(!(rest as i32), |at| ((equal + at) >> shift) as i32)
}
