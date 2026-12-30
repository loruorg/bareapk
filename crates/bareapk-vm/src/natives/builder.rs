//! `java.lang.AbstractStringBuilder`: the ways to add text that nearly all code uses, and the string at the end. The Java code
//! for them works too. It goes through several methods for each piece of text.
//!
//! A builder has bytes, one or two for each character, and grows as the Java code lets it grow.

use std::sync::atomic::Ordering::Relaxed;

use crate::object::Ref;
use crate::strings::Text;
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/AbstractStringBuilder")
        .replace(
            "append",
            "(Ljava/lang/String;)Ljava/lang/AbstractStringBuilder;",
            |env: &Env, this: Ref, s: Ref| {
                let text = if s.is_null() { Text::Narrow(b"null") } else { env.text(s) };
                append(env, this, &text)
            },
        )
        .replace("append", "(C)Ljava/lang/AbstractStringBuilder;", |env: &Env, this: Ref, c: u16| {
            // One byte is enough for more characters here than in a string.
            match u8::try_from(c) {
                Ok(byte) => append(env, this, &Text::Narrow(&[byte])),
                Err(_) => append(env, this, &Text::Wide(&[c])),
            }
        })
        .replace("append", "(I)Ljava/lang/AbstractStringBuilder;", |env: &Env, this: Ref, n: i32| {
            append(env, this, &Text::Narrow(Decimal::new(n.into()).digits()))
        })
        .replace("append", "(J)Ljava/lang/AbstractStringBuilder;", |env: &Env, this: Ref, n: i64| {
            append(env, this, &Text::Narrow(Decimal::new(n).digits()))
        })
        .replace("append", "(Z)Ljava/lang/AbstractStringBuilder;", |env: &Env, this: Ref, is: bool| {
            append(env, this, &Text::Narrow(if is { b"true" } else { b"false" }))
        });
    reg.class("java/lang/StringBuilder").replace("toString", "()Ljava/lang/String;", to_string);
}

/// A number as text.
struct Decimal {
    /// Room for the smallest `long`.
    text: [u8; 20],
    start: usize,
}

impl Decimal {
    fn new(n: i64) -> Decimal {
        let (mut text, mut start, mut rest) = ([0; 20], 20, n.unsigned_abs());
        loop {
            start -= 1;
            text[start] = b'0' + (rest % 10) as u8;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        if n < 0 {
            start -= 1;
            text[start] = b'-';
        }
        Decimal { text, start }
    }

    fn digits(&self) -> &[u8] {
        &self.text[self.start..]
    }
}

/// The length of an array of bytes that has `have` now and needs `need`.
fn grown(have: usize, need: usize, is_wide: bool) -> Option<usize> {
    /// The largest array that Java code asks for if a smaller one is enough.
    const LARGE: usize = i32::MAX as usize - 8;
    let wanted = need.max(have * 2 + (2 << u32::from(is_wide)));
    let len = if wanted <= LARGE { wanted } else { need.max(LARGE) };
    (len < i32::MAX as usize).then_some(len)
}

/// The numbers of an array as they are in memory.
fn bytes_of(units: &[u16]) -> &[u8] {
    const { assert!(cfg!(target_endian = "little")) };
    // SAFETY: each number has two bytes, and bytes need no alignment.
    unsafe { std::slice::from_raw_parts(units.as_ptr().cast(), units.len() * 2) }
}

/// Writes units to a place in an array of bytes, two bytes for each.
///
/// # Safety
/// `to` has room for them.
unsafe fn put_wide(units: impl Iterator<Item = u16>, to: *mut u8) {
    for (i, u) in units.enumerate() {
        // SAFETY: as the caller says.
        unsafe { to.add(i * 2).cast::<[u8; 2]>().write(u.to_le_bytes()) }
    }
}

fn append(env: &Env, this: Ref, text: &Text<'_>) -> Result<Ref, Thrown> {
    let known = env.vm().known();
    let count = env.load_at::<i32>(this, known.builder_count, Relaxed);
    let was_wide = env.load_at::<i8>(this, known.builder_coder, Relaxed) != 0;
    let is_wide = was_wide || matches!(text, Text::Wide(_));
    let too_long = || env.throw("java/lang/OutOfMemoryError", "Required length exceeds implementation limit");
    let total = i32::try_from(text.len()).ok().and_then(|n| count.checked_add(n)).ok_or_else(too_long)?;
    let value: Ref = env.load_at(this, known.builder_value, Relaxed);
    // Another thread that uses the builder at the same time can make a mess, but nothing outside of the array.
    let old = env.array_range::<i8>(value, 0, count << i32::from(was_wide))?;
    let have = env.array_len(value);
    let need = (total as usize) << u32::from(was_wide);
    let mut len = if need > have { grown(have, need, was_wide).ok_or_else(too_long)? } else { have };
    if is_wide != was_wide {
        len = len.checked_mul(2).filter(|n| *n < i32::MAX as usize).ok_or_else(too_long)?;
    }
    let mut to = value;
    if len != have || is_wide != was_wide {
        to = env.new_array::<i8>(len)?;
        let start = env.elements::<i8>(to)?.as_ptr().cast::<u8>();
        // SAFETY: the new array has room for more than the old text, and nobody else sees it.
        unsafe {
            if is_wide == was_wide {
                std::ptr::copy_nonoverlapping(old.as_ptr().cast(), start, old.len());
            } else {
                put_wide(old.iter().map(|b| u16::from(b as u8)), start);
            }
        }
        env.store_at(this, known.builder_value, to, Relaxed);
        env.store_at(this, known.builder_coder, i8::from(is_wide), Relaxed);
    }
    let place =
        env.array_range::<i8>(to, count << i32::from(is_wide), (text.len() << u32::from(is_wide)) as i32)?;
    let place = place.as_ptr().cast::<u8>();
    // SAFETY: the range has room for the text, and a string is never a part of an array.
    unsafe {
        match text {
            Text::Narrow(t) if !is_wide => std::ptr::copy_nonoverlapping(t.as_ptr(), place, t.len()),
            Text::Narrow(t) => put_wide(t.iter().map(|b| u16::from(*b)), place),
            Text::Wide(t) => std::ptr::copy_nonoverlapping(bytes_of(t).as_ptr(), place, t.len() * 2),
        }
    }
    env.store_at(this, known.builder_count, total, Relaxed);
    Ok(this)
}

fn to_string(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let known = env.vm().known();
    let count = env.load_at::<i32>(this, known.builder_count, Relaxed);
    if count == 0 {
        return env.intern_literal(b"");
    }
    let is_wide = env.load_at::<i8>(this, known.builder_coder, Relaxed) != 0;
    let value: Ref = env.load_at(this, known.builder_value, Relaxed);
    let text = env.array_range::<i8>(value, 0, count.saturating_mul(1 + i32::from(is_wide)))?;
    // SAFETY: the array belongs to the builder. If another thread changes it, the string has old or new characters. The data
    // of an array starts at a multiple of four.
    unsafe {
        if is_wide {
            return env.new_string_utf16(std::slice::from_raw_parts(text.as_ptr().cast(), count as usize));
        }
        env.new_string_latin1(std::slice::from_raw_parts(text.as_ptr().cast(), text.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_text() {
        for n in [0, 7, -1, 10, -100, 1234567890, i64::from(i32::MIN), i64::MAX, i64::MIN] {
            assert_eq!(Decimal::new(n).digits(), n.to_string().as_bytes());
        }
    }

    #[test]
    fn builders_grow_as_in_java() {
        assert_eq!(grown(16, 17, false), Some(34));
        assert_eq!(grown(16, 100, false), Some(100));
        assert_eq!(grown(32, 34, true), Some(68));
        assert_eq!(grown(1 << 30, (1 << 30) + 1, false), Some(i32::MAX as usize - 8));
        assert_eq!(grown(i32::MAX as usize - 8, i32::MAX as usize, false), None);
    }
}
