//! What a library of the platform offers, read from its file.

use super::{BadElf, Entry, Header, PT_DYNAMIC};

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

impl Exports {
    /// Leaves out the names that no app means: helpers of the compiler, which old libraries offer by mistake. Apps have their
    /// own in another library, and the linker takes the first that it finds.
    pub fn without_helpers(mut self) -> Exports {
        self.functions.retain(|name| !name.starts_with("__"));
        self.variables.retain(|v| !v.name.starts_with("__"));
        self
    }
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
        let word = self.header.class.word();
        let mut b = [0; 8];
        b[..word].copy_from_slice(self.at(address, word as u64).filter(|b| b.len() == word)?);
        Some(u64::from_le_bytes(b))
    }

    fn number(&self, address: u64) -> Option<u32> {
        Some(u32::from_le_bytes(self.at(address, 4)?.try_into().ok()?))
    }

    /// The number of symbols of a library, from its newer hash table. That one has a list for each bucket, and the last symbol
    /// of the library is at the end of the last list.
    fn hashed(&self, table: u64) -> Option<u64> {
        let part = |i: u64| self.number(table.wrapping_add(4 * i)).map(u64::from);
        let (buckets, first, filter) = (part(0)?, part(1)?, part(2)?);
        let starts = table.wrapping_add(16 + filter * self.header.class.word() as u64);
        let last =
            self.at(starts, 4 * buckets)?.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).max();
        // The symbols before the first one are those of other libraries.
        let Some(mut last) = last.map(u64::from).filter(|last| *last >= first) else { return Some(first) };
        let lists = starts.wrapping_add(4 * buckets);
        while self.number(lists.wrapping_add(4 * (last - first)))? & 1 == 0 {
            last += 1;
        }
        Some(last + 1)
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

/// Reads the names that a library exports, and its variables.
pub fn read(bytes: &[u8]) -> Result<Exports, BadElf> {
    let f = File { bytes, header: Header::parse(bytes)? };
    let bad = BadElf("a table lies outside of the file");
    let dynamic = f.header.segments.iter().find(|s| s.kind == PT_DYNAMIC).ok_or(BadElf("it has no names"))?;
    let mut tags = std::collections::HashMap::new();
    let mut needed = vec![];
    let class = f.header.class;
    let word = class.word() as u64;
    for i in 0..dynamic.filesz / (2 * word) {
        let at = dynamic.vaddr + 2 * word * i;
        let (tag, value) = (f.word(at).ok_or(bad)?, f.word(at + word).ok_or(bad)?);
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
        if kind == super::relative(f.header.machine) {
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

    // Files of 32 bits have the number to add in the place itself.
    if let (Some(at), Some(len)) = (get(17), get(18)) {
        for i in 0..len / 8 {
            let entry = at + 8 * i;
            let (place, kind) = (f.word(entry).ok_or(bad)?, f.word(entry + 4).ok_or(bad)?);
            note(place, kind, f.word(place).unwrap_or(0));
        }
    }

    let needed = needed.iter().filter_map(|n| f.text(strings + n)).collect();
    let mut out = Exports { needed, ..Exports::default() };
    // Only the hash tables know the number of symbols. A library without both has no names that anybody can find.
    let size = class.symbol() as u64;
    let count = match (get(4), get(0x6fff_fef5)) {
        (Some(old), _) => f.number(old.wrapping_add(4)).ok_or(bad)?.into(),
        (None, Some(new)) => f.hashed(new).ok_or(bad)?,
        (None, None) => 0,
    };
    for i in 1..count {
        let Some(entry) = f.at(symbols + size * i, size).and_then(|e| Entry::parse(class, e)) else { break };
        let Entry { name: name_at, value, size, info, section } = entry;
        let (kind, binding) = (info & 15, info >> 4);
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
            let in_place = f.word(value).filter(|v| size == word && *v != 0);
            let to = pointers.get(&value).copied().or(in_place);
            let target = to.filter(|_| size == word).and_then(|t| f.at(t, TARGET)).map(<[u8]>::to_vec);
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
    fn a_library_with_only_the_newer_hash_table_has_the_same_names() {
        for exported in [0, 1, 40] {
            let mut b = Builder::new(EM_AARCH64);
            b.code = vec![0; 8 * exported + 8];
            b.functions = (0..exported).map(|i| (format!("function_{i}"), 8 * i as u64)).collect();
            b.data = vec![0; 16];
            b.imports = vec![("__cxa_atexit".into(), 0), ("malloc".into(), 8)];
            let mut file = b.build();
            let both = read(&file).unwrap();
            assert_eq!((both.functions.len(), both.wanted.len()), (exported, 2));
            let header = Header::parse(&file).unwrap();
            let dynamic = header.segments.iter().find(|s| s.kind == PT_DYNAMIC).unwrap();
            let from = dynamic.offset as usize;
            let tag = (from..).step_by(16).find(|&at| file[at..at + 8] == 4u64.to_le_bytes()).unwrap();
            // A tag that nobody knows.
            file[tag..tag + 8].copy_from_slice(&0x6000_0fffu64.to_le_bytes());
            assert_eq!(read(&file).unwrap(), both);
        }
    }

    #[test]
    fn libraries_of_the_platform_do_not_export_what_they_want() {
        let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
            eprintln!("SKIPPED: set BAREAPK_IMAGE to the platform folder to run this test");
            return;
        };
        let folders = std::fs::read_dir(image.join("lib")).unwrap();
        let files = folders.flat_map(|folder| std::fs::read_dir(folder.unwrap().path()).unwrap());
        for path in files.map(|file| file.unwrap().path()).filter(|path| path.is_file()) {
            let e = read(&std::fs::read(&path).unwrap()).unwrap();
            let own: std::collections::HashSet<&String> =
                e.functions.iter().chain(e.variables.iter().map(|v| &v.name)).collect();
            let both: Vec<&String> = e.wanted.iter().filter(|name| own.contains(name)).collect();
            assert!(both.is_empty(), "{}: {both:?}", path.display());
        }
    }

    #[test]
    fn helpers_of_a_compiler_are_left_out() {
        let variable = |name: &str| Variable { name: name.into(), content: vec![], target: None };
        let all = Exports {
            functions: ["AAsset_read", "__aeabi_uidiv", "__emutls_get_address", "_ZN1a1bEv"]
                .map(String::from)
                .into(),
            variables: vec![variable("AMEDIAFORMAT_KEY_MIME"), variable("__bss_start")],
            ..Exports::default()
        };
        let left = all.without_helpers();
        assert_eq!(left.functions, ["AAsset_read", "_ZN1a1bEv"]);
        assert_eq!(left.variables, [variable("AMEDIAFORMAT_KEY_MIME")]);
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
