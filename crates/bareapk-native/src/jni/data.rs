//! Strings, arrays and buffers.

use bareapk_vm::{Ref, Text};

use super::{Answer, Call, Trouble};
use crate::user;

// Strings.

pub fn new_string(c: &mut Call<'_>) -> Answer {
    let (at, len) = (c.arg(1), c.int(2));
    let count =
        usize::try_from(len).map_err(|_| Trouble::Fatal(format!("NewString with {len} characters")))?;
    // Without characters the address has no meaning, and can be null.
    let bytes = match count {
        0 => Vec::new(),
        _ => user::read_bytes(at, 2 * count)
            .map_err(|_| Trouble::Fatal(format!("NewString with the invalid address {at:#x}")))?,
    };
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    Ok(c.local(c.env.new_string_utf16(&units)?))
}

pub fn new_string_utf(c: &mut Call<'_>) -> Answer {
    if c.arg(1) == 0 {
        return Ok(0);
    }
    let text = c.text(c.arg(1))?;
    Ok(c.local(c.env.new_string_mutf8(&text)?))
}

fn string<'a>(c: &Call<'a>) -> Result<Text<'a>, Trouble> {
    let r = c.object(1)?;
    c.env.text_of(r).ok_or_else(|| Trouble::Fatal(format!("a {} is no string", c.env.class_of(r).name())))
}

/// The form of text that JNI and DEX files have: zero has two bytes, and halves of a pair have three each.
fn encode(text: &Text<'_>, from: usize, to: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(to - from + 1);
    for i in from..to {
        let u = text.unit(i);
        match u {
            1..=0x7f => out.push(u as u8),
            0 | 0x80..=0x7ff => out.extend([0xc0 | (u >> 6) as u8, 0x80 | (u & 63) as u8]),
            // Android writes whole characters above U+FFFF with four bytes.
            0xd800..=0xdbff if i + 1 < to && matches!(text.unit(i + 1), 0xdc00..=0xdfff) => {
                let v = 0x1_0000 + ((u as u32 & 0x3ff) << 10) + (text.unit(i + 1) as u32 & 0x3ff);
                out.extend([
                    0xf0 | (v >> 18) as u8,
                    0x80 | (v >> 12 & 63) as u8,
                    0x80 | (v >> 6 & 63) as u8,
                    0x80 | (v & 63) as u8,
                ]);
            }
            0xdc00..=0xdfff if i > from && matches!(text.unit(i - 1), 0xd800..=0xdbff) => {}
            _ => out.extend([0xe0 | (u >> 12) as u8, 0x80 | (u >> 6 & 63) as u8, 0x80 | (u & 63) as u8]),
        }
    }
    out
}

pub fn string_length(c: &mut Call<'_>) -> Answer {
    Ok(string(c)?.len() as u64)
}

pub fn string_utf_length(c: &mut Call<'_>) -> Answer {
    let t = string(c)?;
    Ok(if let Text::Narrow(b) = t { b.len() } else { encode(&t, 0, t.len()).len() } as u64)
}

/// Lends bytes to the guest until it gives them back.
fn lend(c: &mut Call<'_>, bytes: Vec<u8>) -> Answer {
    let loan = c.t().process().clone().lend(bytes);
    let loan = loan.map_err(|e| Trouble::Fatal(format!("no memory for a copy of a text: {e}")))?;
    let at = loan.address();
    c.rt.copies.lock().insert(at, loan);
    Ok(at)
}

fn tell_copy(c: &Call<'_>, copy: bool) -> Result<(), Trouble> {
    if c.arg(2) == 0 { Ok(()) } else { c.write(c.arg(2), copy as u8) }
}

pub fn string_utf_chars(c: &mut Call<'_>) -> Answer {
    if c.arg(1) == 0 {
        return Ok(0);
    }
    let t = string(c)?;
    let mut bytes = if let Text::Narrow(b) = t {
        let mut v = Vec::with_capacity(b.len() + 1);
        v.extend_from_slice(b);
        v
    } else {
        encode(&t, 0, t.len())
    };
    bytes.push(0);
    tell_copy(c, true)?;
    lend(c, bytes)
}

pub fn string_chars(c: &mut Call<'_>) -> Answer {
    let t = string(c)?;
    let mut bytes = Vec::with_capacity(2 * t.len() + 2);
    bytes.extend(t.units().chain([0]).flat_map(u16::to_le_bytes));
    tell_copy(c, true)?;
    lend(c, bytes)
}

/// Objects do not move, so wide text needs no copy.
pub fn string_critical(c: &mut Call<'_>) -> Answer {
    match string(c)? {
        Text::Wide(t) => {
            tell_copy(c, false)?;
            c.env.lend(t.as_ptr().cast(), size_of_val(t));
            Ok(t.as_ptr() as u64)
        }
        Text::Narrow(_) => string_chars(c),
    }
}

/// Gives back what one of the functions above has lent. An address in the heap was no copy.
pub fn release_chars(c: &mut Call<'_>) -> Answer {
    let loan = c.rt.copies.lock().remove(&user::host(c.arg(2)));
    drop(loan);
    Ok(0)
}

/// The range of a string that the arguments 2 and 3 name.
fn range(c: &Call<'_>, t: &Text<'_>) -> Result<(usize, usize), Trouble> {
    let (start, len) = (c.int(2) as i64, c.int(3) as i64);
    if start < 0 || len < 0 || start + len > t.len() as i64 {
        let text = format!("offset={start} length={len} string.length()={}", t.len());
        return Err(c.env.throw("java/lang/StringIndexOutOfBoundsException", &text).into());
    }
    Ok((start as usize, (start + len) as usize))
}

pub fn string_region(c: &mut Call<'_>) -> Answer {
    let t = string(c)?;
    let (from, to) = range(c, &t)?;
    let bytes: Vec<u8> = (from..to).flat_map(|i| t.unit(i).to_le_bytes()).collect();
    copy_out(c.arg(4), &bytes)?;
    Ok(0)
}

pub fn string_utf_region(c: &mut Call<'_>) -> Answer {
    let t = string(c)?;
    let (from, to) = range(c, &t)?;
    let mut bytes = encode(&t, from, to);
    bytes.push(0);
    copy_out(c.arg(4), &bytes)?;
    Ok(0)
}

fn copy_out(at: u64, bytes: &[u8]) -> Result<(), Trouble> {
    user::write_bytes(at, bytes).map_err(|_| Trouble::Fatal(format!("result at the invalid address {at:#x}")))
}

// Arrays.

pub fn array_length(c: &mut Call<'_>) -> Answer {
    let r = c.object(1)?;
    let n = c.env.length_of(r);
    n.map(|n| n as u64).ok_or_else(|| Trouble::Fatal(format!("a {} is no array", c.env.class_of(r).name())))
}

pub fn new_array(c: &mut Call<'_>, letter: u8) -> Answer {
    Ok(c.local(c.env.new_primitive_array(letter, c.int(1))?))
}

pub fn new_object_array(c: &mut Call<'_>) -> Answer {
    let (len, class, first) = (c.int(1), c.class(2)?, c.get(c.arg(3))?);
    let Ok(len) = usize::try_from(len) else {
        return Err(c.env.throw("java/lang/NegativeArraySizeException", &len.to_string()).into());
    };
    let array = c.env.new_object_array(class, len)?;
    if !first.is_null() {
        for i in 0..len {
            c.env.store_element(array, i as i32, first)?;
        }
    }
    Ok(c.local(array))
}

pub fn object_element(c: &mut Call<'_>) -> Answer {
    let one = c.env.array_range::<Ref>(c.object(1)?, c.int(2), 1)?;
    Ok(c.local(one.get(0)))
}

pub fn set_object_element(c: &mut Call<'_>) -> Answer {
    c.env.store_element(c.object(1)?, c.int(2), c.get(c.arg(3))?)?;
    Ok(0)
}

fn primitive_array(c: &Call<'_>) -> Result<(*mut u8, usize, usize), Trouble> {
    let r = c.object(1)?;
    let of = || Trouble::Fatal(format!("a {} is no array of a primitive type", c.env.class_of(r).name()));
    let (data, bytes) = c.env.array_bytes(r).ok_or_else(of)?;
    let len = c.env.length_of(r).unwrap_or(0);
    Ok((data, bytes, len))
}

/// The elements themselves: arrays do not move, so guest code can work on them without a copy.
pub fn array_elements(c: &mut Call<'_>) -> Answer {
    let (data, bytes, _) = primitive_array(c)?;
    tell_copy(c, false)?;
    c.env.lend(data, bytes);
    Ok(data as u64)
}

pub fn array_region(c: &mut Call<'_>, store: bool) -> Answer {
    let (data, bytes, len) = primitive_array(c)?;
    let (start, count, at) = (c.int(2) as i64, c.int(3) as i64, c.arg(4));
    if start < 0 || count < 0 || start + count > len as i64 {
        let text = format!("offset={start} length={count} src.length={len}");
        return Err(c.env.throw("java/lang/ArrayIndexOutOfBoundsException", &text).into());
    }
    if count == 0 {
        return Ok(0);
    }
    let size = bytes / len;
    let (from, n) = (start as usize * size, count as usize * size);
    // SAFETY: the range was checked, and an array stays where it is. Other threads can write to it, as in Java.
    let elements = unsafe { std::slice::from_raw_parts_mut(data.add(from), n) };
    let copied = if store {
        bareapk_os::fault::copy_from(user::host(at) as usize, elements)
    } else {
        user::write_bytes(at, elements)
    };
    copied.map_err(|_| Trouble::Fatal(format!("elements at the invalid address {at:#x}")))?;
    Ok(0)
}

// Buffers.

pub fn new_direct_buffer(c: &mut Call<'_>) -> Answer {
    // Java code uses the address too, so it is one of this program.
    let at = if c.arg(1) == 0 { 0 } else { user::host(c.arg(1)) as i64 };
    let capacity = c.long(2)? as i64;
    let Some(capacity) = i32::try_from(capacity).ok().filter(|n| *n >= 0) else {
        let text = format!("the capacity {capacity} does not fit into a buffer");
        return Err(c.env.throw("java/lang/IllegalArgumentException", &text).into());
    };
    let made = c.env.new_object("java/nio/DirectByteBuffer", "(JI)V", (at, capacity))?;
    Ok(c.local(made))
}

fn buffer(c: &Call<'_>) -> Result<Option<Ref>, Trouble> {
    let r = c.get(c.arg(1))?;
    let class = c.env.find_class("java/nio/Buffer")?;
    Ok(c.env.is_instance(r, class).then_some(r))
}

pub fn direct_buffer_address(c: &mut Call<'_>) -> Answer {
    let Some(b) = buffer(c)? else { return Ok(0) };
    if !c.env.call::<bool>(b, "isDirect", "()Z", ())? {
        return Ok(0);
    }
    Ok(c.env.field::<i64>(b, "address")? as u64)
}

pub fn direct_buffer_capacity(c: &mut Call<'_>) -> Answer {
    match buffer(c)? {
        Some(b) => {
            let n = c.env.field::<i32>(b, "capacity")?;
            c.give(b'J', n as u64)
        }
        None => c.give(b'J', -1i64 as u64),
    }
}
