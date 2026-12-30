//! ELF files of 64 bits: reading them, finding symbols of a loaded one, and making small ones.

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

/// The head of a file: enough to map it.
#[derive(Clone, Debug)]
pub struct Header {
    pub machine: u16,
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
        if b.get(4..6) != Some(&[2, 1]) {
            return Err(BadElf("it is not little-endian with 64 bits"));
        }
        let short = BadElf("it is too short");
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

fn mem64(at: u64) -> Option<u64> {
    read(at).map(u64::from_le_bytes)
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
        let mut l = Loaded { base, symtab: 0, strtab: 0, strsz: 0, gnu_hash: 0, count: 0, soname: None };
        for i in 0..dynamic.memsz / 16 {
            let at = bias.wrapping_add(dynamic.vaddr) + i * 16;
            let (tag, value) = (mem64(at)?, mem64(at + 8)?);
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
            let at = self.symtab + i * 24;
            let (name_at, info, section) =
                (mem32(at)?, read::<1>(at + 4)?[0], u16::from_le_bytes(read(at + 6)?));
            if section == 0 || info >> 4 == 0 || self.text(name_at as u64)? != name.as_bytes() {
                return None;
            }
            let value = mem64(at + 8)?;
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
        let table = self.gnu_hash + 16 + bloom * 8;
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
