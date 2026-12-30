//! Makes small ELF files.

use super::{PT_DYNAMIC, PT_INTERP, PT_LOAD, PT_PHDR};

/// Makes a shared library, or a program, from code and names.
///
/// The layout is one page range that can be read and run (headers, tables, code) and one for data. Every address in it is
/// relative to its start.
pub struct Builder {
    pub machine: u16,
    pub soname: Option<String>,
    pub needed: Vec<String>,
    /// Makes it a program with this interpreter that starts at `entry` in the code.
    pub interpreter: Option<String>,
    pub entry: u64,
    pub code: Vec<u8>,
    /// Names and their place in the code.
    pub functions: Vec<(String, u64)>,
    /// Names of variables, with the contents of the data part and their place in it.
    pub data: Vec<u8>,
    pub objects: Vec<(String, u64, u64)>,
    /// Places in the data that have the address of another one.
    pub pointers: Vec<(u64, u64)>,
}

impl Builder {
    pub fn new(machine: u16) -> Builder {
        Builder {
            machine,
            soname: None,
            needed: vec![],
            interpreter: None,
            entry: 0,
            code: vec![],
            functions: vec![],
            data: vec![],
            objects: vec![],
            pointers: vec![],
        }
    }

    pub fn build(self) -> Vec<u8> {
        const HEAD: usize = 64;
        let phnum = 4 + self.interpreter.is_some() as usize;
        let mut strings = vec![0u8];
        let mut string = |s: &str| {
            let at = strings.len() as u64;
            strings.extend_from_slice(s.as_bytes());
            strings.push(0);
            at
        };
        let soname = self.soname.as_deref().map(&mut string);
        let needed: Vec<u64> = self.needed.iter().map(|n| string(n)).collect();
        // Symbols in the order of the buckets of the hash table: name, place, size, type, in the data part.
        let mut symbols: Vec<(u32, u64, u64, u64, u8, bool)> = vec![];
        let hash = |s: &str| s.bytes().fold(5381u32, |h, b| h.wrapping_mul(33).wrapping_add(b as u32));
        for (name, at) in &self.functions {
            symbols.push((hash(name), string(name), *at, 8, 2, false));
        }
        for (name, at, size) in &self.objects {
            symbols.push((hash(name), string(name), *at, *size, 1, true));
        }
        let buckets = (symbols.len() / 2).max(1) as u32;
        symbols.sort_by_key(|s| s.0 % buckets);

        let align = |n: usize, to: usize| n.next_multiple_of(to);
        let interp_at = HEAD + phnum * 56;
        let interp = self.interpreter.as_ref().map(|i| [i.as_bytes(), &[0]].concat()).unwrap_or_default();
        let symtab_at = align(interp_at + interp.len(), 8);
        let hash_at = symtab_at + 24 * (symbols.len() + 1);
        let hash_len = 16 + 8 + 4 * buckets as usize + 4 * symbols.len();
        let strtab_at = hash_at + hash_len;
        let rela_at = align(strtab_at + strings.len(), 8);
        let code_at = align(rela_at + 24 * self.pointers.len(), 16);
        // Pages of 64 KB between the parts, so that they never share a page of the host.
        let data_at = align(code_at + self.code.len(), 0x10000);
        let dynamic_at = data_at + align(self.data.len(), 16);

        let mut dynamic: Vec<(u64, u64)> = needed.iter().map(|n| (1, *n)).collect();
        if let Some(s) = soname {
            dynamic.push((14, s));
        }
        dynamic.extend([
            (5, strtab_at as u64),
            (6, symtab_at as u64),
            (10, strings.len() as u64),
            (11, 24),
            (0x6fff_fef5, hash_at as u64),
        ]);
        if !self.pointers.is_empty() {
            dynamic.extend([(7, rela_at as u64), (8, 24 * self.pointers.len() as u64), (9, 24)]);
        }
        dynamic.push((0, 0));
        let end = dynamic_at + dynamic.len() * 16;

        // Android's linker wants to see the dynamic part and its texts as sections too.
        let mut out = Vec::with_capacity(end + 3 * 64);
        out.extend_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
        out.extend(3u16.to_le_bytes());
        out.extend(self.machine.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        let entry = if self.interpreter.is_some() { code_at as u64 + self.entry } else { 0 };
        out.extend(entry.to_le_bytes());
        out.extend((HEAD as u64).to_le_bytes());
        out.extend((end as u64).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        for n in [64u16, 56, phnum as u16, 64, 3, 2] {
            out.extend(n.to_le_bytes());
        }
        let mut segment = |kind: u32, flags: u32, at: usize, len: usize, align: u64| {
            out.extend(kind.to_le_bytes());
            out.extend(flags.to_le_bytes());
            for n in [at as u64, at as u64, at as u64, len as u64, len as u64, align] {
                out.extend(n.to_le_bytes());
            }
        };
        segment(PT_PHDR, 4, HEAD, phnum * 56, 8);
        if !interp.is_empty() {
            segment(PT_INTERP, 4, interp_at, interp.len(), 1);
        }
        segment(PT_LOAD, 5, 0, code_at + self.code.len(), 0x10000);
        segment(PT_LOAD, 6, data_at, end - data_at, 0x10000);
        segment(PT_DYNAMIC, 6, dynamic_at, end - dynamic_at, 8);

        out.extend_from_slice(&interp);
        out.resize(symtab_at + 24, 0);
        for (_, name, at, size, kind, in_data) in &symbols {
            out.extend((*name as u32).to_le_bytes());
            // Global, and any section that is not "undefined".
            out.extend([1 << 4 | kind, 0]);
            out.extend(1u16.to_le_bytes());
            out.extend((at + if *in_data { data_at } else { code_at } as u64).to_le_bytes());
            out.extend(size.to_le_bytes());
        }
        // The bloom filter lets everything through.
        for n in [buckets, 1, 1, 0] {
            out.extend(n.to_le_bytes());
        }
        out.extend(u64::MAX.to_le_bytes());
        for b in 0..buckets {
            let first = symbols.iter().position(|s| s.0 % buckets == b).map_or(0, |i| i + 1);
            out.extend((first as u32).to_le_bytes());
        }
        for (i, s) in symbols.iter().enumerate() {
            let last = symbols.get(i + 1).is_none_or(|n| n.0 % buckets != s.0 % buckets);
            out.extend((s.0 & !1 | last as u32).to_le_bytes());
        }
        out.extend_from_slice(&strings);
        out.resize(rela_at, 0);
        for (at, to) in &self.pointers {
            // The start of the library plus the last number.
            for n in [data_at as u64 + at, super::relative(self.machine), data_at as u64 + to] {
                out.extend(n.to_le_bytes());
            }
        }
        out.resize(code_at, 0);
        out.extend_from_slice(&self.code);
        out.resize(data_at, 0);
        out.extend_from_slice(&self.data);
        out.resize(dynamic_at, 0);
        for (tag, value) in &dynamic {
            out.extend(tag.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.resize(end + 64, 0);
        for (kind, at, len, link, entry) in
            [(6u64, dynamic_at, end - dynamic_at, 2u64, 16u64), (3, strtab_at, strings.len(), 0, 0)]
        {
            // No name and the type in the first word, then flags, address, place, size, link, alignment and size of an entry.
            for n in [kind << 32, 2, at as u64, at as u64, len as u64, link, 1, entry] {
                out.extend(n.to_le_bytes());
            }
        }
        out
    }
}
