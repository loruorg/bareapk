//! `java.lang.String` and its factory.

use crate::object::Ref;
use crate::strings::Text;
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/String")
        .method("charAt", "(I)C", char_at)
        .method("compareTo", "(Ljava/lang/String;)I", compare)
        .method("concat", "(Ljava/lang/String;)Ljava/lang/String;", concat)
        .method("doRepeat", "(I)Ljava/lang/String;", repeat)
        .method("doReplace", "(CC)Ljava/lang/String;", replace)
        .method("fastSubstring", "(II)Ljava/lang/String;", |env: &Env, s: Ref, start: i32, len: i32| {
            substring(env, s, start, len)
        })
        .method("fillBytesLatin1", "([BI)V", |env: &Env, s: Ref, to: Ref, at: i32| {
            let text = env.text(s);
            let out = env.array_range::<i8>(to, at, text.len() as i32)?;
            text.units().enumerate().for_each(|(i, u)| out.set(i, u as i8));
            Ok(())
        })
        .method("fillBytesUTF16", "([BI)V", |env: &Env, s: Ref, to: Ref, at: i32| {
            let text = env.text(s);
            let out = env.array_range::<i8>(to, at, (text.len() * 2) as i32)?;
            text.units().enumerate().for_each(|(i, u)| out.write(i * 2, &u.to_le_bytes().map(|b| b as i8)));
            Ok(())
        })
        .method("getCharsNoCheck", "(II[CI)V", get_chars)
        .method("intern", "()Ljava/lang/String;", |env: &Env, s: Ref| env.intern(s))
        .method("toCharArray", "()[C", |env: &Env, s: Ref| {
            let len = env.text(s).len();
            let array = env.new_array::<u16>(len)?;
            copy_chars(env, s, 0, len, env.elements::<u16>(array)?.as_ptr());
            Ok(array)
        })
        // Java code for these works too. It looks at one character after the other.
        .replace("equals", "(Ljava/lang/Object;)Z", |env: &Env, a: Ref, b: Ref| {
            a == b || !b.is_null() && env.class_of(b).is_string() && env.text(a).same(&env.text(b))
        })
        .replace("hashCode", "()I", |env: &Env, s: Ref| env.string_hash(s))
        .replace("indexOf", "(II)I", index_of)
        .replace("indexOf", "(I)I", |env: &Env, s: Ref, c: i32| index_of(env, s, c, 0))
        .replace("indexOf", "(Ljava/lang/String;)I", |env: &Env, s: Ref, other: Ref| find(env, s, other, 0))
        .replace("indexOf", "(Ljava/lang/String;I)I", find);
    reg.class("java/lang/StringFactory")
        .method("newStringFromBytes", "([BIII)Ljava/lang/String;", from_bytes)
        .method(
            "newStringFromChars",
            "(II[C)Ljava/lang/String;",
            |env: &Env, start: i32, len: i32, chars: Ref| {
                let part = env.array_range::<u16>(chars, start, len)?;
                // SAFETY: nearly all callers have the array alone. If another thread writes to it, the string has old or new
                // characters, as on a phone, and never more of them than it has room for.
                env.new_string_utf16(unsafe { part.as_slice() })
            },
        )
        .method("newStringFromString", "(Ljava/lang/String;)Ljava/lang/String;", |env: &Env, s: Ref| {
            if s.is_null() {
                return Err(env.throw_null("toCopy == null"));
            }
            substring(env, s, 0, env.text(s).len() as i32)
        })
        .method("newStringFromUtf8Bytes", "([BII)Ljava/lang/String;", from_utf8)
        .method(
            "newStringFromUtf16Bytes",
            "([BII)Ljava/lang/String;",
            |env: &Env, bytes: Ref, at: i32, len: i32| {
                // `at` and `len` count characters.
                let part = env.array_range::<i8>(bytes, at.saturating_mul(2), len.saturating_mul(2))?;
                let units: Vec<u16> = (0..len as usize)
                    .map(|i| u16::from_le_bytes([part.get(i * 2) as u8, part.get(i * 2 + 1) as u8]))
                    .collect();
                env.new_string_utf16(&units)
            },
        );
    reg.class("libcore/util/CharsetUtils")
        .method("asciiBytesToChars", "([BII[C)V", |env: &Env, bytes: Ref, at: i32, len: i32, chars: Ref| {
            let from = env.array_range::<i8>(bytes, at, len)?;
            let to = env.array_range::<u16>(chars, 0, len)?;
            from.iter().enumerate().for_each(|(i, b)| to.set(i, if b < 0 { 0xfffd } else { b as u16 }));
            Ok(())
        })
        .method("toAsciiBytes", "(Ljava/lang/String;II)[B", |env: &Env, s: Ref, at: i32, len: i32| {
            narrow(env, s, at, len, 0x7f)
        })
        .method("toIsoLatin1Bytes", "(Ljava/lang/String;II)[B", |env: &Env, s: Ref, at: i32, len: i32| {
            narrow(env, s, at, len, 0xff)
        })
        .method("toUtf8Bytes", "(Ljava/lang/String;II)[B", to_utf8);
}

fn bounds(env: &Env, s: Ref, index: i32) -> Thrown {
    let text = format!("index={index}, length={}", env.text(s).len());
    env.throw("java/lang/StringIndexOutOfBoundsException", &text)
}

fn char_at(env: &Env, s: Ref, i: i32) -> Result<u16, Thrown> {
    let text = env.text(s);
    if i as u32 as usize >= text.len() { Err(bounds(env, s, i)) } else { Ok(text.unit(i as usize)) }
}

fn compare(env: &Env, a: Ref, b: Ref) -> Result<i32, Thrown> {
    if b.is_null() {
        return Err(env.throw_null("rhs == null"));
    }
    let (a, b) = (env.text(a), env.text(b));
    let differ = match (a, b) {
        (Text::Narrow(x), Text::Narrow(y)) => difference(x, y),
        (Text::Wide(x), Text::Wide(y)) => difference(x, y),
        _ => a.units().zip(b.units()).position(|(x, y)| x != y),
    };
    Ok(match differ {
        Some(at) => i32::from(a.unit(at)) - i32::from(b.unit(at)),
        None => a.len() as i32 - b.len() as i32,
    })
}

/// The first place where two texts have different units, up to the end of the shorter one.
fn difference<T: PartialEq>(a: &[T], b: &[T]) -> Option<usize> {
    const PART: usize = 16;
    let len = a.len().min(b.len());
    let (a, b) = (&a[..len], &b[..len]);
    let equal = a.chunks(PART).zip(b.chunks(PART)).take_while(|(x, y)| x == y).count() * PART;
    let rest = a.get(equal..)?.iter().zip(b.get(equal..)?);
    rest.enumerate().find(|(_, (x, y))| x != y).map(|(at, _)| equal + at)
}

fn is_wide(t: &Text<'_>) -> bool {
    matches!(t, Text::Wide(_))
}

/// Writes the units of `t` to the start of `to`.
fn put_wide(t: &Text<'_>, to: &mut [u16]) {
    match t {
        Text::Narrow(t) => to.iter_mut().zip(*t).for_each(|(o, c)| *o = (*c).into()),
        Text::Wide(t) => to[..t.len()].copy_from_slice(t),
    }
}

fn concat(env: &Env, a: Ref, b: Ref) -> Result<Ref, Thrown> {
    if b.is_null() {
        return Err(env.throw_null("string arg == null"));
    }
    let (x, y) = (env.text(a), env.text(b));
    if x.is_empty() || y.is_empty() {
        return Ok(if y.is_empty() { a } else { b });
    }
    env.string_with(x.len() + y.len(), is_wide(&x) || is_wide(&y), |narrow, wide| {
        if let (Text::Narrow(x), Text::Narrow(y)) = (x, y) {
            narrow[..x.len()].copy_from_slice(x);
            narrow[x.len()..].copy_from_slice(y);
        } else {
            put_wide(&x, wide);
            put_wide(&y, &mut wide[x.len()..]);
        }
    })
}

fn repeat(env: &Env, s: Ref, n: i32) -> Result<Ref, Thrown> {
    let text = env.text(s);
    let Some(len) = text.len().checked_mul(n.max(0) as usize).filter(|l| *l < 1 << 30) else {
        return Err(env.throw_no_memory(usize::MAX));
    };
    env.string_with(len, is_wide(&text) && len > 0, |narrow, wide| match text {
        Text::Narrow(t) if !t.is_empty() => narrow.chunks_mut(t.len()).for_each(|c| c.copy_from_slice(t)),
        Text::Wide(t) => wide.chunks_mut(t.len()).for_each(|c| c.copy_from_slice(t)),
        Text::Narrow(_) => {}
    })
}

fn replace(env: &Env, s: Ref, old: u16, new: u16) -> Result<Ref, Thrown> {
    let text = env.text(s);
    // The caller has found the old one in the string.
    if let (Text::Narrow(t), Ok(old), Ok(new @ 1..0x80)) = (text, u8::try_from(old), u8::try_from(new)) {
        return env.string_with(t.len(), false, |narrow, _| {
            narrow.iter_mut().zip(t).for_each(|(to, c)| *to = if *c == old { new } else { *c });
        });
    }
    let units: Vec<u16> = text.units().map(|u| if u == old { new } else { u }).collect();
    env.new_string_utf16(&units)
}

fn substring(env: &Env, s: Ref, start: i32, len: i32) -> Result<Ref, Thrown> {
    let text = env.text(s);
    let range = start as usize..start as usize + len as usize;
    if start < 0 || len < 0 || range.end > text.len() {
        return Err(bounds(env, s, start));
    }
    match text {
        Text::Narrow(t) => env.string_from_ascii(&t[range], false),
        Text::Wide(t) => env.new_string_utf16(&t[range]),
    }
}

fn copy_chars(env: &Env, s: Ref, start: usize, len: usize, to: *mut u16) {
    // SAFETY: the callers checked that the range is in the text and that `to` has room for it.
    unsafe {
        match env.text(s) {
            Text::Narrow(t) => {
                t[start..start + len].iter().enumerate().for_each(|(i, c)| *to.add(i) = (*c).into())
            }
            Text::Wide(t) => std::ptr::copy_nonoverlapping(t[start..start + len].as_ptr(), to, len),
        }
    }
}

fn get_chars(env: &Env, s: Ref, start: i32, end: i32, to: Ref, at: i32) -> Result<(), Thrown> {
    let len = end - start;
    if start < 0 || len < 0 || end as usize > env.text(s).len() {
        return Err(bounds(env, s, start));
    }
    let out = env.array_range::<u16>(to, at, len)?;
    copy_chars(env, s, start as usize, len as usize, out.as_ptr());
    Ok(())
}

fn index_of(env: &Env, s: Ref, c: i32, from: i32) -> i32 {
    let text = env.text(s);
    let from = (from.max(0) as usize).min(text.len());
    let found = match (text, u32::try_from(c).ok().and_then(char::from_u32)) {
        (Text::Narrow(t), _) => t[from..].iter().position(|u| i32::from(*u) == c),
        (Text::Wide(t), Some(c)) if c > '\u{ffff}' => {
            let mut pair = [0; 2];
            c.encode_utf16(&mut pair);
            t[from..].windows(2).position(|w| w == pair)
        }
        (Text::Wide(t), _) => t[from..].iter().position(|u| i32::from(*u) == c),
    };
    found.map_or(-1, |i| (i + from) as i32)
}

fn find(env: &Env, s: Ref, other: Ref, from: i32) -> Result<i32, Thrown> {
    if other.is_null() {
        return Err(env.throw_null("str == null"));
    }
    let (text, other) = (env.text(s), env.text(other));
    let from = (from.max(0) as usize).min(text.len());
    if other.is_empty() {
        return Ok(from as i32);
    }
    let found = match (text, other) {
        (Text::Narrow(t), Text::Narrow(o)) => search(&t[from..], o),
        (Text::Wide(t), Text::Wide(o)) => search(&t[from..], o),
        (Text::Wide(t), Text::Narrow(o)) => {
            let o: Vec<u16> = o.iter().map(|c| (*c).into()).collect();
            search(&t[from..], &o)
        }
        (Text::Narrow(_), Text::Wide(_)) => None,
    };
    Ok(found.map_or(-1, |i| (i + from) as i32))
}

/// Looks for the first unit and compares the rest there.
fn search<T: PartialEq + Copy>(text: &[T], want: &[T]) -> Option<usize> {
    let last = text.len().checked_sub(want.len())?;
    let mut at = 0;
    while at <= last {
        at += text[at..=last].iter().position(|c| *c == want[0])?;
        if text[at..at + want.len()] == *want {
            return Some(at);
        }
        at += 1;
    }
    None
}

fn from_bytes(env: &Env, bytes: Ref, high: i32, at: i32, len: i32) -> Result<Ref, Thrown> {
    let part = env.array_range::<i8>(bytes, at, len)?;
    let units: Vec<u16> = part.iter().map(|b| u16::from(b as u8) | (high as u16) << 8).collect();
    env.new_string_utf16(&units)
}

fn from_utf8(env: &Env, bytes: Ref, at: i32, len: i32) -> Result<Ref, Thrown> {
    let part: Vec<u8> = env.array_range::<i8>(bytes, at, len)?.iter().map(|b| b as u8).collect();
    if part.iter().all(|b| (1..0x80).contains(b)) {
        return env.string_from_ascii(&part, false);
    }
    // Java replaces damaged sequences in the same pieces as Rust: one for each longest valid start of a sequence.
    env.new_string(&String::from_utf8_lossy(&part))
}

fn units_of(env: &Env, s: Ref, at: i32, len: i32) -> Result<Vec<u16>, Thrown> {
    let text = env.text(s);
    if at < 0 || len < 0 || i64::from(at) + i64::from(len) > text.len() as i64 {
        return Err(bounds(env, s, at));
    }
    Ok((at as usize..(at + len) as usize).map(|i| text.unit(i)).collect())
}

fn narrow(env: &Env, s: Ref, at: i32, len: i32, max: u16) -> Result<Ref, Thrown> {
    let units = units_of(env, s, at, len)?;
    // One `?` stands for a character of two units.
    let bytes: Vec<i8> = char::decode_utf16(units)
        .map(|c| c.ok().filter(|c| *c as u32 <= max.into()).map_or(b'?', |c| c as u8) as i8)
        .collect();
    env.new_array_from(&bytes)
}

fn to_utf8(env: &Env, s: Ref, at: i32, len: i32) -> Result<Ref, Thrown> {
    let units = units_of(env, s, at, len)?;
    let mut bytes = Vec::with_capacity(units.len());
    for c in char::decode_utf16(units) {
        let mut buffer = [0; 4];
        bytes.extend_from_slice(c.unwrap_or('?').encode_utf8(&mut buffer).as_bytes());
    }
    env.new_array_from(bytemuck::cast_slice::<u8, i8>(&bytes))
}
