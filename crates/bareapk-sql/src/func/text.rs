//! Functions for texts.

use super::{Context, Functions};
use crate::error::{Error, Result};
use crate::value::Value;

/// The part of a text before a zero byte, where C would stop.
fn until_zero(text: &[u8]) -> &[u8] {
    &text[..text.iter().position(|b| *b == 0).unwrap_or(text.len())]
}

/// Starts of characters. Broken UTF-8 counts each lead byte.
fn char_count(text: &[u8]) -> usize {
    text.iter().filter(|b| **b & 0xc0 != 0x80).count()
}

fn length(value: &Value) -> Value {
    match value {
        Value::Null => Value::Null,
        Value::Blob(b) => Value::Int(b.len() as i64),
        Value::Text(t) => Value::Int(char_count(until_zero(t.bytes())) as i64),
        other => Value::Int(other.to_text().len() as i64),
    }
}

fn substr(args: &[Value]) -> Value {
    if args.iter().any(Value::is_null) {
        return Value::Null;
    }
    let is_blob = matches!(args[0], Value::Blob(_));
    let own = args[0].to_text();
    let bytes = own.bytes();
    let chars = if is_blob { bytes.len() } else { char_count(bytes) } as i64;
    let mut start = args[1].to_int();
    let mut len = args.get(2).map_or(i64::MAX, Value::to_int);
    let is_backward = len < 0;
    len = len.saturating_abs();
    if start < 0 {
        start = start.saturating_add(chars);
        if start < 0 {
            len = if is_backward { len } else { len.saturating_add(start).max(0) };
            start = 0;
            if is_backward {
                len = 0;
            }
        }
    } else if start > 0 {
        start -= 1;
    } else if len > 0 && !is_backward {
        len -= 1;
    }
    if is_backward {
        let end = start;
        start = start.saturating_sub(len);
        if start < 0 {
            start = 0;
        }
        len = end - start;
    }
    let (from, to) = (start.min(chars) as usize, start.saturating_add(len).min(chars) as usize);
    if is_blob {
        return Value::blob(&bytes[from..to.max(from)]);
    }
    let place = |n: usize| {
        if bytes.is_ascii() {
            return n.min(bytes.len());
        }
        let mut starts = bytes.iter().enumerate().filter(|(_, b)| **b & 0xc0 != 0x80).map(|(i, _)| i);
        starts.nth(n).unwrap_or(bytes.len())
    };
    Value::text(&bytes[place(from)..place(to.max(from))])
}

fn instr(args: &[Value]) -> Value {
    if args.iter().any(Value::is_null) {
        return Value::Null;
    }
    let (text, part) = (args[0].to_text(), args[1].to_text());
    let (text_bytes, part_bytes) = (text.bytes(), part.bytes());
    if part_bytes.is_empty() {
        return Value::Int(1);
    }
    let found = text_bytes.windows(part_bytes.len()).position(|w| w == part_bytes);
    let are_blobs = matches!((&args[0], &args[1]), (Value::Blob(_), Value::Blob(_)));
    Value::Int(found.map_or(0, |i| if are_blobs { i } else { char_count(&text_bytes[..i]) } as i64 + 1))
}

fn replace(args: &[Value]) -> Result<Value> {
    if args.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    let (text, old, new) = (args[0].to_text(), args[1].to_text(), args[2].to_text());
    let (text, old, new) = (text.bytes(), old.bytes(), new.bytes());
    if old.is_empty() {
        return Ok(Value::text(text));
    }
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(old) {
            out.extend_from_slice(new);
            at += old.len();
            if out.len() > 1_000_000_000 {
                return Err(super::scalar::too_big());
            }
        } else {
            out.push(text[at]);
            at += 1;
        }
    }
    Ok(Value::Text(out.into()))
}

fn trim(args: &[Value], start: bool, end: bool) -> Value {
    if args.iter().any(Value::is_null) {
        return Value::Null;
    }
    let text = args[0].to_text();
    let set = args.get(1).map_or(" ".to_owned(), |s| s.to_text().text().into_owned());
    let set: Vec<char> = set.chars().collect();
    let text = text.text();
    let mut out: &str = &text;
    if start {
        out = out.trim_start_matches(&set[..]);
    }
    if end {
        out = out.trim_end_matches(&set[..]);
    }
    out.into()
}

/// The first character at a place, and what comes after it. Broken bytes are characters of their own.
fn next_char(text: &[u8]) -> Option<(u32, &[u8])> {
    let first = *text.first()?;
    if first < 0xc0 {
        return Some((first.into(), &text[1..]));
    }
    let mut code = u32::from(first)
        & if first < 0xe0 {
            0x1f
        } else if first < 0xf0 {
            0x0f
        } else {
            0x07
        };
    let more = text[1..].iter().take(3).take_while(|b| **b & 0xc0 == 0x80).count();
    for byte in &text[1..=more] {
        code = code << 6 | u32::from(byte & 0x3f);
    }
    Some((code, &text[1 + more..]))
}

fn lower(c: u32) -> u32 {
    if (65..=90).contains(&c) { c + 32 } else { c }
}

/// `LIKE`. ASCII letters are equal in both cases, unless a setting says no.
pub(crate) fn like(mut pattern: &[u8], mut text: &[u8], escape: Option<u32>, is_exact: bool) -> bool {
    let fold = |c: u32| if is_exact { c } else { lower(c) };
    while let Some((c, rest)) = next_char(pattern) {
        pattern = rest;
        if Some(c) == escape {
            let Some((c, rest)) = next_char(pattern) else { return false };
            pattern = rest;
            match next_char(text) {
                Some((t, rest)) if fold(t) == fold(c) => text = rest,
                _ => return false,
            }
            continue;
        }
        if c == u32::from(b'%') {
            // Several signs in a row are one, but each `_` needs a character.
            while let Some((c, rest)) = next_char(pattern) {
                if c == u32::from(b'_') && escape != Some(c) {
                    let Some((_, rest)) = next_char(text) else { return false };
                    text = rest;
                } else if c != u32::from(b'%') || escape == Some(c) {
                    break;
                }
                pattern = rest;
            }
            if pattern.is_empty() {
                return true;
            }
            loop {
                if like(pattern, text, escape, is_exact) {
                    return true;
                }
                let Some((_, rest)) = next_char(text) else { return false };
                text = rest;
            }
        }
        let Some((t, rest)) = next_char(text) else { return false };
        if c != u32::from(b'_') && fold(c) != fold(t) {
            return false;
        }
        text = rest;
    }
    text.is_empty()
}

/// `GLOB`
pub(crate) fn glob(mut pattern: &[u8], mut text: &[u8]) -> bool {
    while let Some((c, rest)) = next_char(pattern) {
        pattern = rest;
        match u8::try_from(c) {
            Ok(b'*') => {
                while let Some((c, rest)) = next_char(pattern) {
                    if c == u32::from(b'?') {
                        let Some((_, rest)) = next_char(text) else { return false };
                        text = rest;
                    } else if c != u32::from(b'*') {
                        break;
                    }
                    pattern = rest;
                }
                if pattern.is_empty() {
                    return true;
                }
                loop {
                    if glob(pattern, text) {
                        return true;
                    }
                    let Some((_, rest)) = next_char(text) else { return false };
                    text = rest;
                }
            }
            Ok(b'?') => {
                let Some((_, rest)) = next_char(text) else { return false };
                text = rest;
            }
            Ok(b'[') => {
                let Some((t, rest)) = next_char(text) else { return false };
                text = rest;
                let Some((fits, rest)) = in_brackets(pattern, t) else { return false };
                if !fits {
                    return false;
                }
                pattern = rest;
            }
            _ => match next_char(text) {
                Some((t, rest)) if t == c => text = rest,
                _ => return false,
            },
        }
    }
    text.is_empty()
}

/// Whether a character is in `[...]`, and the pattern after it.
fn in_brackets(mut pattern: &[u8], t: u32) -> Option<(bool, &[u8])> {
    let (mut found, mut last, mut is_first) = (false, None, true);
    let invert = pattern.first() == Some(&b'^');
    if invert {
        pattern = &pattern[1..];
    }
    loop {
        let (c, rest) = next_char(pattern)?;
        pattern = rest;
        if c == u32::from(b']') && !is_first {
            return Some((found != invert, pattern));
        }
        is_first = false;
        let end = next_char(pattern).filter(|(e, _)| *e != u32::from(b']'));
        if let (Some(low), true, Some((high, rest))) = (last, c == u32::from(b'-'), end) {
            found |= (low..=high).contains(&t);
            pattern = rest;
            last = None;
        } else {
            found |= c == t;
            last = Some(c);
        }
    }
}

fn like_call(context: &mut Context<'_>, args: &[Value]) -> Result<Value> {
    if args.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    let escape = match args.get(2) {
        Some(escape) => {
            let text = escape.to_text();
            let (c, rest) = next_char(text.bytes()).unwrap_or((0, b"."));
            if !rest.is_empty() {
                return Err(Error::sql("ESCAPE expression must be a single character"));
            }
            Some(c)
        }
        None => None,
    };
    let (pattern, text) = (args[0].to_text(), args[1].to_text());
    if pattern.len() > 50_000 {
        return Err(Error::sql("LIKE or GLOB pattern too complex"));
    }
    Ok(like(pattern.bytes(), text.bytes(), escape, context.core.settings.case_sensitive_like).into())
}

fn concat(parts: &[Value], between: &str) -> Value {
    let all: Vec<_> =
        parts.iter().filter(|p| !p.is_null()).map(|p| p.to_text().text().into_owned()).collect();
    all.join(between).into()
}

pub(crate) fn register(f: &mut Functions) {
    f.scalar("length", (1, 1), |_, a| Ok(length(&a[0])));
    f.scalar("octet_length", (1, 1), |_, a| {
        Ok(if a[0].is_null() { Value::Null } else { Value::Int(a[0].to_text().len() as i64) })
    });
    f.scalar("substr", (2, 3), |_, a| Ok(substr(a)));
    f.scalar("substring", (2, 3), |_, a| Ok(substr(a)));
    f.scalar("instr", (2, 2), |_, a| Ok(instr(a)));
    f.scalar("replace", (3, 3), |_, a| replace(a));
    f.scalar("trim", (1, 2), |_, a| Ok(trim(a, true, true)));
    f.scalar("ltrim", (1, 2), |_, a| Ok(trim(a, true, false)));
    f.scalar("rtrim", (1, 2), |_, a| Ok(trim(a, false, true)));
    f.scalar("lower", (1, 1), |_, a| {
        Ok(if a[0].is_null() {
            Value::Null
        } else {
            Value::Text(a[0].to_text().bytes().to_ascii_lowercase().into())
        })
    });
    f.scalar("upper", (1, 1), |_, a| {
        Ok(if a[0].is_null() {
            Value::Null
        } else {
            Value::Text(a[0].to_text().bytes().to_ascii_uppercase().into())
        })
    });
    f.scalar("unicode", (1, 1), |_, a| {
        let text = a[0].to_text();
        Ok(next_char(text.bytes()).map_or(Value::Null, |(c, _)| Value::Int(c.into())))
    });
    f.scalar("char", (0, usize::MAX), |_, a| {
        let char_of =
            |v: &Value| u32::try_from(v.to_int()).ok().and_then(char::from_u32).unwrap_or('\u{fffd}');
        Ok(a.iter().map(char_of).collect::<String>().into())
    });
    f.scalar("concat", (1, usize::MAX), |_, a| Ok(concat(a, "")));
    f.scalar("concat_ws", (2, usize::MAX), |_, a| {
        Ok(if a[0].is_null() { Value::Null } else { concat(&a[1..], &a[0].to_text().text()) })
    });
    f.scalar("like", (2, 3), like_call);
    f.scalar("glob", (2, 2), |_, a| {
        if a.iter().any(Value::is_null) {
            return Ok(Value::Null);
        }
        Ok(glob(a[0].to_text().bytes(), a[1].to_text().bytes()).into())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_fit() {
        let like = |p: &str, t: &str| like(p.as_bytes(), t.as_bytes(), Some(u32::from(b'\\')), false);
        assert!(like("a%C", "AbbC") && like("%", "") && like("_ä%", "xÄ".to_lowercase().as_str()));
        assert!(!like("a_", "a") && like("a\\%", "a%") && !like("a\\%", "ab") && like("%b%c", "abxbc"));
        let glob = |p: &str, t: &str| glob(p.as_bytes(), t.as_bytes());
        assert!(glob("a*[b-d]", "axxc") && !glob("A", "a") && glob("[^a]?", "bc") && glob("[]x]", "]"));
    }

    #[test]
    fn parts_of_texts() {
        let part = |t: &str, a: i64, b: Option<i64>| {
            let mut args = vec![Value::from(t), Value::Int(a)];
            args.extend(b.map(Value::Int));
            substr(&args).to_text().text().into_owned()
        };
        assert_eq!(part("hello", 2, Some(3)), "ell");
        assert_eq!(part("hello", -3, None), "llo");
        assert_eq!(part("hello", 0, Some(2)), "h");
        assert_eq!(part("hello", 4, Some(-2)), "el");
        assert_eq!(part("hello", -7, Some(3)), "h");
        assert_eq!(part("häß", 2, Some(1)), "ä");
    }
}
