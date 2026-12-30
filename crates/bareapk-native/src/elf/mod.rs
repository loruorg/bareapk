//! ELF files: reading them, finding symbols of a loaded one, and making small ones. Files of 32 and of 64 bits have the same
//! parts, with numbers of another size at other places.

mod build;
pub mod exports;

use bareapk_os::fault;
pub use build::Builder;

/// What is wrong with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadElf(pub &'static str);

impl std::fmt::Display for BadElf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not a usable ELF file: {}", self.0)
    }
}

impl std::error::Error for BadElf {}

pub const EM_AARCH64: u16 = 183;
pub const EM_X86_64: u16 = 62;
pub const EM_ARM: u16 = 40;

/// The kind of a relocation that adds the start of the library to a number.
fn relative(machine: u16) -> u64 {
    match machine {
        EM_X86_64 => 8,
        EM_ARM => 23,
        _ => 0x403,
    }
}

/// The kind of a relocation that writes the address of a symbol.
fn address_of(machine: u16) -> u64 {
    match machine {
        EM_X86_64 => 6,
        EM_ARM => 21,
        _ => 0x401,
    }
}

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// One entry of the program headers.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub kind: u32,
    /// Bit 0 execute, bit 1 write, bit 2 read.
    pub flags: u32,
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
}

impl Segment {
    pub fn is_load(&self) -> bool {
        self.kind == PT_LOAD
    }

    /// The `PROT_*` bits for `mmap`.
    pub fn prot(&self) -> i32 {
        ((self.flags >> 2 & 1) | (self.flags & 2) | (self.flags & 1) << 2) as i32
    }
}

/// The size of the numbers of a file, and what follows from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Class {
    pub wide: bool,
}

impl Class {
    pub fn of(machine: u16) -> Class {
        Class { wide: machine != EM_ARM }
    }

    /// Bytes of an address.
    pub fn word(self) -> usize {
        if self.wide { 8 } else { 4 }
    }

    /// Bytes of an entry in the table of symbols.
    pub fn symbol(self) -> usize {
        if self.wide { 24 } else { 16 }
    }

    /// Bytes of the head and of an entry of the program headers.
    fn heads(self) -> (usize, usize) {
        if self.wide { (64, 56) } else { (52, 32) }
    }
}

/// An entry of the table of symbols.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub name: u32,
    pub value: u64,
    pub size: u64,
    pub info: u8,
    pub section: u16,
}

impl Entry {
    fn parse(class: Class, b: &[u8]) -> Option<Entry> {
        Some(if class.wide {
            Entry {
                name: u32_at(b, 0)?,
                info: *b.get(4)?,
                section: u16_at(b, 6)?,
                value: u64_at(b, 8)?,
                size: u64_at(b, 16)?,
            }
        } else {
            Entry {
                name: u32_at(b, 0)?,
                value: u32_at(b, 4)?.into(),
                size: u32_at(b, 8)?.into(),
                info: *b.get(12)?,
                section: u16_at(b, 14)?,
            }
        })
    }

    fn write(&self, class: Class, out: &mut Vec<u8>) {
        out.extend(self.name.to_le_bytes());
        if class.wide {
            out.extend([self.info, 0]);
            out.extend(self.section.to_le_bytes());
            out.extend(self.value.to_le_bytes());
            out.extend(self.size.to_le_bytes());
        } else {
            out.extend((self.value as u32).to_le_bytes());
            out.extend((self.size as u32).to_le_bytes());
            out.extend([self.info, 0]);
            out.extend(self.section.to_le_bytes());
        }
    }
}

/// The head of a file: enough to map it.
#[derive(Clone, Debug)]
pub struct Header {
    pub machine: u16,
    pub class: Class,
    /// A program with fixed addresses, not one that can lie anywhere.
    pub fixed: bool,
    pub entry: u64,
    pub phoff: u64,
    pub segments: Vec<Segment>,
}

impl Header {
    /// Reads the head from the first bytes of a file. 4 KB hold the program headers of every usual file.
    pub fn parse(b: &[u8]) -> Result<Header, BadElf> {
        if b.get(..4) != Some(b"\x7fELF") {
            return Err(BadElf("the magic number is missing"));
        }
        let class = match b.get(4..6) {
            Some(&[2, 1]) => Class { wide: true },
            Some(&[1, 1]) => Class { wide: false },
            _ => return Err(BadElf("it is not little-endian with 32 or 64 bits")),
        };
        let short = BadElf("it is too short");
        let get32 = || {
            let long = |at: usize| u32_at(b, at).map(u64::from);
            let phoff = long(28)?;
            let count = u16_at(b, 44)? as usize;
            let mut segments = Vec::with_capacity(count.min(64));
            for i in 0..count {
                let at = usize::try_from(phoff).ok()?.checked_add(i * 32).filter(|at| *at < b.len())?;
                segments.push(Segment {
                    kind: u32_at(b, at)?,
                    offset: long(at + 4)?,
                    vaddr: long(at + 8)?,
                    filesz: long(at + 16)?,
                    memsz: long(at + 20)?,
                    flags: u32_at(b, at + 24)?,
                });
            }
            Some(Header {
                machine: u16_at(b, 18)?,
                class,
                fixed: u16_at(b, 16)? == 2,
                entry: long(24)?,
                phoff,
                segments,
            })
        };
        if !class.wide {
            return get32().ok_or(short);
        }
        let get = || {
            let phoff = u64_at(b, 32)?;
            let count = u16_at(b, 56)? as usize;
            let mut segments = Vec::with_capacity(count.min(64));
            for i in 0..count {
                let at = usize::try_from(phoff).ok()?.checked_add(i * 56).filter(|at| *at < b.len())?;
                segments.push(Segment {
                    kind: u32_at(b, at)?,
                    flags: u32_at(b, at + 4)?,
                    offset: u64_at(b, at + 8)?,
                    vaddr: u64_at(b, at + 16)?,
                    filesz: u64_at(b, at + 32)?,
                    memsz: u64_at(b, at + 40)?,
                });
            }
            Some(Header {
                machine: u16_at(b, 18)?,
                class,
                fixed: u16_at(b, 16)? == 2,
                entry: u64_at(b, 24)?,
                phoff,
                segments,
            })
        };
        get().ok_or(short)
    }

    pub fn loads(&self) -> impl Iterator<Item = &Segment> {
        self.segments.iter().filter(|s| s.is_load())
    }

    /// Where the path of the program interpreter is in the file.
    pub fn interpreter(&self) -> Option<(u64, u64)> {
        self.segments.iter().find(|s| s.kind == PT_INTERP).map(|s| (s.offset, s.filesz))
    }

    /// First and last address that the program takes, in whole pages.
    pub fn span(&self) -> Option<(u64, u64)> {
        let from = self.loads().map(|s| s.vaddr & !4095).min()?;
        let to = self.loads().map(|s| s.vaddr.saturating_add(s.memsz)).max()?;
        Some((from, to.checked_add(4095)? & !4095)).filter(|(a, b)| a < b)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Symbol {
    At(u64),
    /// A function that returns the address of the one to use on this processor.
    Indirect(u64),
}

/// A library that the guest's linker has loaded, read from memory.
pub struct Loaded {
    pub base: u64,
    class: Class,
    symtab: u64,
    strtab: u64,
    strsz: u64,
    gnu_hash: u64,
    /// Number of symbols from `DT_HASH`, when there is no GNU table.
    count: u64,
    soname: Option<u64>,
}

fn read<const N: usize>(at: u64) -> Option<[u8; N]> {
    let mut b = [0; N];
    fault::copy_from(usize::try_from(at).ok()?, &mut b).ok()?;
    Some(b)
}

fn mem32(at: u64) -> Option<u32> {
    read(at).map(u32::from_le_bytes)
}

fn word_at(class: Class, at: u64) -> Option<u64> {
    if class.wide { read(at).map(u64::from_le_bytes) } else { mem32(at).map(u64::from) }
}

impl Loaded {
    /// `base` is the address of the ELF header.
    pub fn at(base: u64) -> Option<Loaded> {
        let mut head = [0; 4096];
        fault::copy_from(usize::try_from(base).ok()?, &mut head).ok()?;
        let h = Header::parse(&head).ok()?;
        let first = h.span()?.0;
        let bias = base.wrapping_sub(first);
        let dynamic = h.segments.iter().find(|s| s.kind == PT_DYNAMIC)?;
        let class = h.class;
        let mut l =
            Loaded { base, class, symtab: 0, strtab: 0, strsz: 0, gnu_hash: 0, count: 0, soname: None };
        let word = class.word() as u64;
        for i in 0..dynamic.memsz / (2 * word) {
            let at = bias.wrapping_add(dynamic.vaddr) + i * 2 * word;
            let (tag, value) = (word_at(class, at)?, word_at(class, at + word)?);
            // Android's linker leaves addresses in the table as they are in the file.
            let place = bias.wrapping_add(value);
            match tag {
                0 => break,
                4 => l.count = mem32(place + 4)? as u64,
                5 => l.strtab = place,
                6 => l.symtab = place,
                10 => l.strsz = value,
                14 => l.soname = Some(value),
                0x6fff_fef5 => l.gnu_hash = place,
                _ => {}
            }
        }
        (l.symtab != 0 && l.strtab != 0).then_some(l)
    }

    fn text(&self, at: u64) -> Option<Vec<u8>> {
        let place = self.strtab.checked_add(at).filter(|_| at < self.strsz)?;
        fault::copy_text(place as usize, 4096).ok()
    }

    pub fn soname(&self) -> Option<String> {
        self.text(self.soname?).map(|t| String::from_utf8_lossy(&t).into_owned())
    }

    /// A symbol that the library defines.
    pub fn symbol(&self, name: &str) -> Option<Symbol> {
        let check = |i: u64| {
            let at = self.symtab + i * self.class.symbol() as u64;
            let bytes = if self.class.wide { read::<24>(at)?.to_vec() } else { read::<16>(at)?.to_vec() };
            let Entry { name: name_at, info, section, value, .. } = Entry::parse(self.class, &bytes)?;
            if section == 0 || info >> 4 == 0 || self.text(name_at as u64)? != name.as_bytes() {
                return None;
            }
            // Absolute symbols do not move with the library.
            let address = if section == 0xfff1 { value } else { self.bias()?.wrapping_add(value) };
            Some(if info & 15 == 10 { Symbol::Indirect(address) } else { Symbol::At(address) })
        };
        if self.gnu_hash == 0 {
            return (1..self.count).find_map(check);
        }
        let hash = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33).wrapping_add(b as u32));
        let (buckets, first, bloom) = (
            mem32(self.gnu_hash)? as u64,
            mem32(self.gnu_hash + 4)? as u64,
            mem32(self.gnu_hash + 8)? as u64,
        );
        if buckets == 0 {
            return None;
        }
        let table = self.gnu_hash + 16 + bloom * self.class.word() as u64;
        let mut i = mem32(table + hash as u64 % buckets * 4)? as u64;
        if i < first {
            return None;
        }
        let chain = table + buckets * 4;
        loop {
            let h = mem32(chain + (i - first) * 4)?;
            if h | 1 == hash | 1
                && let Some(found) = check(i)
            {
                return Some(found);
            }
            if h & 1 != 0 {
                return None;
            }
            i += 1;
        }
    }

    /// What to add to an address of the file.
    fn bias(&self) -> Option<u64> {
        let mut head = [0; 4096];
        fault::copy_from(self.base as usize, &mut head).ok()?;
        Some(self.base.wrapping_sub(Header::parse(&head).ok()?.span()?.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_library_can_be_read() {
        let mut b = Builder::new(EM_AARCH64);
        b.soname = Some("libtest.so".into());
        b.needed = vec!["libc.so".into()];
        b.code = vec![0; 400];
        b.functions = (0..40).map(|i| (format!("function_{i}"), i * 8)).collect();
        b.data = vec![7; 24];
        b.objects = vec![("variable".into(), 8, 16)];
        let file = b.build();
        let h = Header::parse(&file).unwrap();
        assert_eq!((h.machine, h.loads().count()), (EM_AARCH64, 2));
        // Offsets and addresses are equal, so the file itself is a loaded library.
        let l = Loaded::at(file.as_ptr() as u64).unwrap();
        assert_eq!(l.soname().as_deref(), Some("libtest.so"));
        let Some(Symbol::At(first)) = l.symbol("function_0") else { panic!() };
        for i in 0..40 {
            assert_eq!(l.symbol(&format!("function_{i}")), Some(Symbol::At(first + i * 8)));
        }
        let Some(Symbol::At(v)) = l.symbol("variable") else { panic!() };
        assert_eq!(read::<2>(v), Some([7, 7]));
        assert_eq!(l.symbol("function_40"), None);
    }

    #[test]
    fn a_library_of_32_bits_has_the_same_parts() {
        let mut b = Builder::new(EM_ARM);
        b.needed = vec!["libdl.so".into()];
        b.code = vec![0; 64];
        b.functions = (0..8).map(|i| (format!("function_{i}"), i * 8)).collect();
        b.data = vec![0; 16];
        b.pointers = vec![(0, 8)];
        b.imports = vec![("dlopen".into(), 12)];
        b.objects = vec![("pointer".into(), 0, 4)];
        let file = b.build();
        let h = Header::parse(&file).unwrap();
        assert_eq!((h.machine, h.class.wide, h.loads().count()), (EM_ARM, false, 2));
        let l = Loaded::at(file.as_ptr() as u64).unwrap();
        let Some(Symbol::At(first)) = l.symbol("function_0") else { panic!() };
        assert_eq!(l.symbol("function_7"), Some(Symbol::At(first + 56)));
        // It wants this one and does not have it.
        assert_eq!(l.symbol("dlopen"), None);
        let e = exports::read(&file).unwrap();
        assert_eq!(
            (e.functions.len(), e.wanted, e.needed),
            (8, vec!["dlopen".into()], vec!["libdl.so".into()])
        );
        assert!(e.variables[0].target.is_some());
    }

    #[test]
    fn damaged_files_are_errors() {
        let mut b = Builder::new(EM_AARCH64);
        b.code = vec![0; 16];
        let file = b.build();
        for len in 0..file.len().min(400) {
            let _ = Header::parse(&file[..len]);
        }
        assert!(Header::parse(b"\x7fELF").is_err());
        assert!(Header::parse(&file[..100]).is_err());
        let mut wild = file.clone();
        wild[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(Header::parse(&wild).is_err());
    }
}
