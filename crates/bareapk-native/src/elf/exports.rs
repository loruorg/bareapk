//! What a library of the platform offers, read from its file.

use super::{BadElf, Header, PT_DYNAMIC};

/// A variable of a library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub content: Vec<u8>,
    /// What it points at, when it has an address: some bytes from there on.
    pub target: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exports {
    pub functions: Vec<String>,
    pub variables: Vec<Variable>,
    /// Names that the library wants from others.
    pub wanted: Vec<String>,
    pub needed: Vec<String>,
}

/// Bytes to keep behind a pointer: names of keys and identifiers are shorter.
const TARGET: u64 = 64;
/// Larger variables are inner data of the library, and nobody outside can use them.
const LARGEST: u64 = 4096;

struct File<'a> {
    bytes: &'a [u8],
    header: Header,
}

impl File<'_> {
    /// The bytes at an address of the loaded library, as far as the file has them.
    fn at(&self, address: u64, len: u64) -> Option<&[u8]> {
        let s = self.header.loads().find(|s| address >= s.vaddr && address - s.vaddr < s.filesz)?;
        let inside = address - s.vaddr;
        let start = usize::try_from(s.offset.checked_add(inside)?).ok()?;
        let len = usize::try_from(len.min(s.filesz - inside)).ok()?;
        self.bytes.get(start..start.checked_add(len)?)
    }

    fn word(&self, address: u64) -> Option<u64> {
        Some(u64::from_le_bytes(self.at(address, 8)?.try_into().ok()?))
    }

    fn text(&self, address: u64) -> Option<String> {
        let b = self.at(address, 4096)?;
        let end = b.iter().position(|c| *c == 0)?;
        Some(String::from_utf8_lossy(&b[..end]).into_owned())
    }
}

/// Numbers with 7 bits in each byte, the last of which has the sign.
struct Numbers<'a>(std::slice::Iter<'a, u8>);

impl Numbers<'_> {
    fn next(&mut self) -> Option<i64> {
        let (mut v, mut shift) = (0i64, 0);
        loop {
            let b = *self.0.next()?;
            if shift < 64 {
                v |= ((b & 0x7f) as i64) << shift;
            }
            shift += 7;
            if b & 0x80 == 0 {
                return Some(if shift < 64 && b & 0x40 != 0 { v | -1 << shift } else { v });
            }
        }
    }
}

/// Reads the packed form of relocations and calls `f` with place, kind and addend.
fn unpack(b: &[u8], mut f: impl FnMut(u64, u64, u64)) -> Option<()> {
    let mut n = Numbers(b.strip_prefix(b"APS2")?.iter());
    let (mut left, mut place) = (n.next()?, n.next()?);
    let mut addend = 0i64;
    while left > 0 {
        let (count, flags) = (n.next()?, n.next()?);
        let step = if flags & 2 != 0 { Some(n.next()?) } else { None };
        let kind = if flags & 1 != 0 { Some(n.next()?) } else { None };
        if flags & 8 == 0 {
            addend = 0;
        } else if flags & 4 != 0 {
            addend = addend.wrapping_add(n.next()?);
        }
        for _ in 0..count {
            place = place.wrapping_add(match step {
                Some(s) => s,
                None => n.next()?,
            });
            let kind = match kind {
                Some(k) => k,
                None => n.next()?,
            };
            if flags & 12 == 8 {
                addend = addend.wrapping_add(n.next()?);
            }
            f(place as u64, kind as u64, addend as u64);
        }
        left -= count.max(1);
    }
    Some(())
}

const RELATIVE: u64 = 0x403;

/// Reads the names that a library exports, and its variables.
pub fn read(bytes: &[u8]) -> Result<Exports, BadElf> {
    let f = File { bytes, header: Header::parse(bytes)? };
    let bad = BadElf("a table lies outside of the file");
    let dynamic = f.header.segments.iter().find(|s| s.kind == PT_DYNAMIC).ok_or(BadElf("it has no names"))?;
    let mut tags = std::collections::HashMap::new();
    let mut needed = vec![];
    for i in 0..dynamic.filesz / 16 {
        let at = dynamic.vaddr + 16 * i;
        let (tag, value) = (f.word(at).ok_or(bad)?, f.word(at + 8).ok_or(bad)?);
        match tag {
            0 => break,
            1 => needed.push(value),
            _ => {
                tags.insert(tag, value);
            }
        }
    }
    let get = |tag: u64| tags.get(&tag).copied();
    let (strings, symbols) = (get(5).ok_or(bad)?, get(6).ok_or(bad)?);

    // Addresses in variables come from relocations.
    let mut pointers = std::collections::HashMap::new();
    let mut note = |place: u64, kind: u64, addend: u64| {
        if kind == RELATIVE {
            pointers.insert(place, addend);
        }
    };
    if let (Some(at), Some(len)) = (get(0x6000_0011), get(0x6000_0012)) {
        unpack(f.at(at, len).ok_or(bad)?, &mut note).ok_or(bad)?;
    }
    if let (Some(at), Some(len)) = (get(7), get(8)) {
        for entry in f.at(at, len).ok_or(bad)?.as_chunks::<24>().0 {
            let w = |i: usize| u64::from_le_bytes(entry[8 * i..8 * i + 8].try_into().unwrap_or_default());
            note(w(0), w(1), w(2));
        }
    }

    let needed = needed.iter().filter_map(|n| f.text(strings + n)).collect();
    let mut out = Exports { needed, ..Exports::default() };
    // The table of symbols ends where that of the texts begins, as all linkers write it.
    let count = strings.saturating_sub(symbols) / 24;
    for i in 1..count {
        let Some(entry) = f.at(symbols + 24 * i, 24).filter(|e| e.len() == 24) else { break };
        let name_at = u32::from_le_bytes(entry[..4].try_into().unwrap_or_default());
        let (kind, binding) = (entry[4] & 15, entry[4] >> 4);
        let section = u16::from_le_bytes([entry[6], entry[7]]);
        let value = u64::from_le_bytes(entry[8..16].try_into().unwrap_or_default());
        let size = u64::from_le_bytes(entry[16..].try_into().unwrap_or_default());
        let Some(name) = f.text(strings + name_at as u64).filter(|n| !n.is_empty()) else { continue };
        if section == 0 {
            out.wanted.push(name);
        } else if binding == 0 {
            continue;
        } else if name == "__cfi_check" {
            // The linker would ask this one about calls, and wants it at the start of a page.
            continue;
        } else if matches!(kind, 2 | 10) {
            out.functions.push(name);
        } else if kind == 1 && size <= LARGEST {
            // What the file does not have is zero at the start.
            let mut content = f.at(value, size).unwrap_or_default().to_vec();
            content.resize(size as usize, 0);
            let in_place =
                (size == 8).then(|| u64::from_le_bytes(content[..].try_into().unwrap_or_default()));
            let to = pointers.get(&value).copied().or(in_place.filter(|v| *v != 0));
            let target = to.filter(|_| size == 8).and_then(|t| f.at(t, TARGET)).map(<[u8]>::to_vec);
            out.variables.push(Variable { name, content, target });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elf::{Builder, EM_AARCH64};

    #[test]
    fn a_library_tells_its_names_and_variables() {
        let mut b = Builder::new(EM_AARCH64);
        b.needed = vec!["libc.so".into()];
        b.code = vec![0; 64];
        b.functions = vec![("first".into(), 0), ("second".into(), 32), ("__cfi_check".into(), 48)];
        b.data = b"\0\0\0\0\0\0\0\0width\0\0\0".to_vec();
        b.objects = vec![("KEY_WIDTH".into(), 0, 8), ("number".into(), 8, 4)];
        b.pointers = vec![(0, 8)];
        let e = read(&b.build()).unwrap();
        let mut names = e.functions.clone();
        names.sort();
        assert_eq!((names, e.needed), (vec!["first".into(), "second".into()], vec!["libc.so".into()]));
        let key = e.variables.iter().find(|v| v.name == "KEY_WIDTH").unwrap();
        assert!(key.target.as_ref().unwrap().starts_with(b"width\0"));
        let number = e.variables.iter().find(|v| v.name == "number").unwrap();
        assert_eq!((&number.content[..], &number.target), (&b"widt"[..], &None));
    }

    #[test]
    fn packed_relocations_are_read() {
        // Two groups: three relative ones 8 bytes apart, then one with its own addend.
        let b = [b"APS2".as_slice(), &[4, 0x80, 1, 3, 3, 8, 0x83, 8, 1, 9, 0x83, 8, 16, 0x7f]].concat();
        let mut all = vec![];
        unpack(&b, |place, kind, addend| all.push((place, kind, addend as i64))).unwrap();
        assert_eq!(all, [(136, 0x403, 0), (144, 0x403, 0), (152, 0x403, 0), (168, 0x403, -1)]);
        assert_eq!(unpack(b"APS2\x05\x00\x05", |_, _, _| ()), None);
    }

    #[test]
    fn damaged_files_are_errors() {
        let mut b = Builder::new(EM_AARCH64);
        b.functions = vec![("f".into(), 0)];
        b.code = vec![0; 8];
        let file = b.build();
        for at in (0..file.len()).step_by(if file.len() > 4096 { 7 } else { 1 }) {
            let mut wrong = file.clone();
            wrong[at] ^= 0xff;
            let _ = read(&wrong);
            let _ = read(&file[..at]);
        }
    }
}
