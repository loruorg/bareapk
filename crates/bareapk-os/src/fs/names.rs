//! Names: how a guest file name is written on the host, and paths as text.
//!
//! Windows forbids some characters and names, and Windows and macOS see `A` and `a` as one file. Private folders are written
//! with the same rule on every host, so a profile can move from one computer to another.

use std::borrow::Cow;

/// Bytes that are not UTF-8 are kept as characters of the private use area from here on.
const RAW_BYTE: u32 = 0xf700;

/// A path of the guest as text. Names in Linux are bytes. What is not UTF-8 is kept and comes back in `to_bytes`.
pub fn from_bytes(path: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(path) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => {
            let mut out = String::with_capacity(path.len() + 8);
            for chunk in path.utf8_chunks() {
                out.push_str(chunk.valid());
                out.extend(chunk.invalid().iter().filter_map(|&b| char::from_u32(RAW_BYTE + b as u32)));
            }
            Cow::Owned(out)
        }
    }
}

pub fn to_bytes(path: &str) -> Cow<'_, [u8]> {
    let raw = |c: char| (RAW_BYTE + 0x80..RAW_BYTE + 0x100).contains(&(c as u32));
    if !path.chars().any(raw) {
        return Cow::Borrowed(path.as_bytes());
    }
    let mut out = Vec::with_capacity(path.len());
    for c in path.chars() {
        if raw(c) {
            out.push((c as u32 - RAW_BYTE) as u8);
        } else {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    Cow::Owned(out)
}

fn forbidden(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*' | '%' | '\0'..='\x1f')
}

/// `CON`, `COM1.txt` and others mean devices on Windows.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let is = |s: &str| stem.eq_ignore_ascii_case(s);
    if ["con", "prn", "aux", "nul", "conin$", "conout$"].into_iter().any(is) {
        return true;
    }
    let bytes = stem.as_bytes();
    // As bytes, because a character can end anywhere in a foreign name.
    let [kind @ .., number] = bytes else { return false };
    (kind.eq_ignore_ascii_case(b"com") || kind.eq_ignore_ascii_case(b"lpt")) && number.is_ascii_digit()
}

fn percent(out: &mut String, c: char) {
    for b in c.encode_utf8(&mut [0; 4]).bytes() {
        out.push('%');
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0').to_ascii_uppercase());
        out.push(char::from_digit((b & 15) as u32, 16).unwrap_or('0').to_ascii_uppercase());
    }
}

/// The host name of a guest name in a private folder.
pub fn encode(name: &str) -> Cow<'_, str> {
    let bad_end = name.ends_with(['.', ' ']);
    let device = is_device(name);
    if !device && !bad_end && !name.contains(forbidden) {
        return Cow::Borrowed(name);
    }
    let mut out = String::with_capacity(name.len() + 6);
    let last = name.chars().count() - 1;
    for (i, c) in name.chars().enumerate() {
        if forbidden(c) || (device && i == 0) || (bad_end && i == last) {
            percent(&mut out, c)
        } else {
            out.push(c)
        }
    }
    Cow::Owned(out)
}

/// The host name for a guest name when the plain one is taken by a name that differs only in case. It has no letter whose
/// case matters, so two different names never meet again. It ends in `%`, which `encode` never does.
pub fn encode_distinct(name: &str) -> String {
    let mut out = String::with_capacity(name.len() * 2);
    for c in name.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.') {
            out.push(c);
        } else {
            percent(&mut out, c);
        }
    }
    out.push('%');
    out
}

/// The guest name of a host name. `None` when no guest name gives it, so it is not a file of the guest.
pub fn decode(host: &str) -> Option<Cow<'_, str>> {
    if !host.contains('%') {
        return Some(Cow::Borrowed(host));
    }
    let body = host.strip_suffix('%').unwrap_or(host);
    let mut bytes = Vec::with_capacity(body.len());
    let mut rest = body.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        rest = tail;
        if b != b'%' {
            bytes.push(b);
            continue;
        }
        let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
        rest = &tail[2..];
    }
    String::from_utf8(bytes).ok().map(Cow::Owned)
}

/// Signs from here on stand for characters that Windows does not allow in a name. Other systems that share files with it write the same
/// ones.
const SIGNS: u32 = 0xf000;

/// The path on Windows of one on shared storage. A person at the computer reads these names, so only what has to change does.
pub fn encode_shared(path: &str) -> Cow<'_, str> {
    let is_odd = |name: &str| name.ends_with(['.', ' ']) || is_device(name);
    let is_forbidden = |c: char| forbidden(c) && c != '%';
    if !path.contains(is_forbidden) && !path.split('/').any(is_odd) {
        return Cow::Borrowed(path);
    }
    let sign = |c: char| char::from_u32(SIGNS + c as u32).unwrap_or(c);
    let name = |name: &str| {
        let (device, bad_end) = (is_device(name), name.ends_with(['.', ' ']));
        let last = name.chars().count().saturating_sub(1);
        let one = |(n, c): (usize, char)| {
            if is_forbidden(c) || device && n == 0 || bad_end && n == last { sign(c) } else { c }
        };
        name.chars().enumerate().map(one).collect::<String>()
    };
    Cow::Owned(path.split('/').map(name).collect::<Vec<_>>().join("/"))
}

/// The name of the guest for one that `encode_shared` made. All others stay as they are.
pub fn decode_shared(host: &str) -> Cow<'_, str> {
    let meant =
        |c: char| (c as u32).checked_sub(SIGNS).filter(|c| (1..0x80).contains(c)).and_then(char::from_u32);
    if !host.contains(|c| meant(c).is_some()) {
        return Cow::Borrowed(host);
    }
    Cow::Owned(host.chars().map(|c| meant(c).unwrap_or(c)).collect())
}

/// The last name of a path and what comes before it. The root has no name.
pub fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Appends a name to a path below a mount, where the root is the empty string.
pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_are_legal_everywhere_and_come_back() {
        for name in [
            "a",
            "a:b",
            "x%2Fy",
            "CON",
            "com1.txt",
            "end.",
            "end ",
            "q?*",
            "ü",
            "\u{1}",
            "100%",
            "..a",
            "nul.x",
            "\u{1f4a9}",
            "é12",
            "com\u{e9}",
        ] {
            let host = encode(name);
            assert!(!host.contains(|c| c != '%' && forbidden(c)), "{host}");
            assert!(!is_device(&host) && !host.ends_with(['.', ' ']), "{host}");
            assert_eq!(decode(&host).as_deref(), Some(name));
            assert_eq!(decode(&encode_distinct(name)).as_deref(), Some(name));
        }
        assert_eq!(encode("file.txt"), "file.txt");
        let distinct: std::collections::HashSet<_> =
            ["Foo", "foo", "FOO", "fOo"].iter().map(|n| encode_distinct(n).to_lowercase()).collect();
        assert_eq!(distinct.len(), 4);
    }

    #[test]
    fn shared_names_stay_readable_on_windows() {
        for plain in ["DCIM/Caf\u{e9} 100%.jpg", "a/b.c", ""] {
            assert!(matches!(encode_shared(plain), Cow::Borrowed(same) if same == plain));
            assert_eq!(decode_shared(plain), plain);
        }
        assert_eq!(encode_shared("Pictures/10:30.png"), "Pictures/10\u{f03a}30.png");
        for path in ["a:b", "q?*<>|\"", "back\\slash", "dot./x", "space ", "CON", "x/nul.txt", "\u{1}"] {
            let host = encode_shared(path);
            let is_legal =
                |name: &str| !name.contains(forbidden) && !name.ends_with(['.', ' ']) && !is_device(name);
            assert!(host.split('/').all(is_legal), "{path:?} became {host:?}");
            assert_eq!(decode_shared(&host), path);
        }
    }

    #[test]
    fn bytes_that_are_not_text_survive() {
        let path = b"/data/\xff\xfe/\xc3\xbc";
        assert_eq!(&*to_bytes(&from_bytes(path)), path);
    }
}
