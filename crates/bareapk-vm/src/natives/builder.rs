//! `java.lang.AbstractStringBuilder`: the ways to add text that nearly all code uses, and the string at the end. The Java code
//! for them works too. It goes through several methods for each piece of text.
//!
//! A builder has bytes, one or two for each character, and grows as the Java code lets it grow.

use std::sync::atomic::Ordering::{Relaxed, Release};

use crate::object::{ARRAY_LENGTH, Ref, array_data};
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

/// The text of a builder: its array with the length, the number of characters, and if each has two bytes. The runtime has
/// checked the types of the fields, so nobody looks at the class of the array again.
struct Content {
    array: Ref,
    data: *mut u8,
    len: usize,
    count: usize,
    is_wide: bool,
}

impl Content {
    fn of(env: &Env, this: Ref) -> Result<Content, Thrown> {
        let known = env.vm().known();
        let array: Ref = env.load_at(this, known.builder_value, Relaxed);
        if array.is_null() {
            return Err(env.throw_null("the array of a builder is null"));
        }
        let content = Content {
            array,
            data: env.at(array.offset() + array_data(0)),
            len: env.load_at::<i32>(array, ARRAY_LENGTH, Relaxed) as usize,
            count: env.load_at::<i32>(this, known.builder_count, Relaxed) as usize,
            is_wide: env.load_at::<i8>(this, known.builder_coder, Relaxed) != 0,
        };
        // Another thread that uses the builder at the same time can make a mess, but nobody leaves the array.
        if content.count << u32::from(content.is_wide) > content.len {
            return Err(
                env.throw("java/lang/ArrayIndexOutOfBoundsException", "a builder used by two threads")
            );
        }
        Ok(content)
    }
}

/// Copies bytes that are mostly few.
///
/// # Safety
/// Both places have `len` bytes and do not overlap.
#[inline(always)]
unsafe fn copy(from: *const u8, to: *mut u8, len: usize) {
    // SAFETY: as the caller says. The two parts of eight or four bytes overlap each other, and cover all bytes.
    unsafe {
        match len {
            8..=16 => {
                let (a, b) = (from.cast::<[u8; 8]>().read(), from.add(len - 8).cast::<[u8; 8]>().read());
                to.cast::<[u8; 8]>().write(a);
                to.add(len - 8).cast::<[u8; 8]>().write(b);
            }
            4..8 => {
                let (a, b) = (from.cast::<[u8; 4]>().read(), from.add(len - 4).cast::<[u8; 4]>().read());
                to.cast::<[u8; 4]>().write(a);
                to.add(len - 4).cast::<[u8; 4]>().write(b);
            }
            0..4 => (0..len).for_each(|i| to.add(i).write(from.add(i).read())),
            _ => std::ptr::copy_nonoverlapping(from, to, len),
        }
    }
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
    let mut now = Content::of(env, this)?;
    let is_wide = now.is_wide || matches!(text, Text::Wide(_));
    let total = now.count + text.len();
    if is_wide != now.is_wide || total << u32::from(now.is_wide) > now.len {
        now = make_room(env, this, &now, total, is_wide)?;
    }
    // SAFETY: the array has room for all characters now, and a string is never a part of an array.
    unsafe {
        let place = now.data.add(now.count << u32::from(is_wide));
        match text {
            Text::Narrow(t) if !is_wide => copy(t.as_ptr(), place, t.len()),
            Text::Narrow(t) => put_wide(t.iter().map(|b| u16::from(*b)), place),
            Text::Wide(t) => put_wide(t.iter().copied(), place),
        }
    }
    env.store_at(this, env.vm().known().builder_count, total as i32, Relaxed);
    Ok(this)
}

/// Gives a builder an array for `total` characters, as the Java code does it.
#[cold]
fn make_room(env: &Env, this: Ref, now: &Content, total: usize, is_wide: bool) -> Result<Content, Thrown> {
    let known = env.vm().known();
    let too_long = || env.throw("java/lang/OutOfMemoryError", "Required length exceeds implementation limit");
    let need = total << u32::from(now.is_wide);
    let mut len =
        if need > now.len { grown(now.len, need, now.is_wide).ok_or_else(too_long)? } else { now.len };
    if is_wide != now.is_wide {
        len *= 2;
    }
    if len >= i32::MAX as usize {
        return Err(too_long());
    }
    let array = env.new_array::<i8>(len)?;
    let data = env.at(array.offset() + array_data(0));
    // SAFETY: the new array has room for more than the old text, and nobody else sees it.
    unsafe {
        if is_wide == now.is_wide {
            std::ptr::copy_nonoverlapping(now.data, data, now.count << u32::from(is_wide));
        } else {
            put_wide((0..now.count).map(|i| u16::from(now.data.add(i).read())), data);
        }
    }
    // Whoever finds the array must see what is in it.
    env.store_at(this, known.builder_value, array, Release);
    env.store_at(this, known.builder_coder, i8::from(is_wide), Relaxed);
    Ok(Content { array, data, len, count: now.count, is_wide })
}

fn to_string(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let now = Content::of(env, this)?;
    if now.count == 0 {
        return env.intern_literal(b"");
    }
    // SAFETY: the text lies in the array. If another thread changes it, the string has old or new characters. The data of an
    // array starts at a multiple of four.
    let made = unsafe {
        if now.is_wide {
            env.new_string_utf16(std::slice::from_raw_parts(now.data.cast(), now.count))
        } else {
            env.new_string_latin1(std::slice::from_raw_parts(now.data, now.count))
        }
    };
    // The array lives until here.
    std::hint::black_box(now.array);
    made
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
