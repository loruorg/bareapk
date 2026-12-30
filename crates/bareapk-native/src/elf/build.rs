//! Makes small ELF files.

use super::{Class, Entry, PT_DYNAMIC, PT_INTERP, PT_LOAD, PT_PHDR};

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
    /// Functions of other libraries, and the places in the data that get their addresses.
    pub imports: Vec<(String, u64)>,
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
            imports: vec![],
        }
    }

    pub fn build(self) -> Vec<u8> {
        let class = Class::of(self.machine);
        let (word, symbol_size) = (class.word(), class.symbol());
        let (head, program_size) = class.heads();
        // Relocations have the number that is added in the entry, or in the place that they change.
        let relocation_size = if class.wide { 24 } else { 8 };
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
        let imports: Vec<(u64, u64)> = self.imports.iter().map(|(name, at)| (string(name), *at)).collect();
        let buckets = (symbols.len() / 2).max(1) as u32;
        symbols.sort_by_key(|s| s.0 % buckets);

        let align = |n: usize, to: usize| n.next_multiple_of(to);
        let interp_at = head + phnum * program_size;
        let interp = self.interpreter.as_ref().map(|i| [i.as_bytes(), &[0]].concat()).unwrap_or_default();
        let symtab_at = align(interp_at + interp.len(), 8);
        // The first symbol is empty, and those of other libraries come before the ones that can be found.
        let first = 1 + imports.len();
        let hash_at = symtab_at + symbol_size * (first + symbols.len());
        let hash_len = 16 + word + 4 * buckets as usize + 4 * symbols.len();
        // Linkers from before the newer table want the old one too, with one list for all symbols.
        let old_hash_at = align(hash_at + hash_len, 4);
        let strtab_at = old_hash_at + 4 * (3 + first + symbols.len());
        let rela_at = align(strtab_at + strings.len(), 8);
        let code_at = align(rela_at + relocation_size * (self.pointers.len() + imports.len()), 16);
        // Pages of 64 KB between the parts, so that they never share a page of the host.
        let data_at = align(code_at + self.code.len(), 0x10000);
        let dynamic_at = data_at + align(self.data.len(), 16);

        let mut dynamic: Vec<(u64, u64)> = needed.iter().map(|n| (1, *n)).collect();
        if let Some(s) = soname {
            dynamic.push((14, s));
        }
        dynamic.extend([
            (4, old_hash_at as u64),
            (5, strtab_at as u64),
            (6, symtab_at as u64),
            (10, strings.len() as u64),
            (11, symbol_size as u64),
            (0x6fff_fef5, hash_at as u64),
        ]);
        if !(self.pointers.is_empty() && imports.is_empty()) {
            let tag = if class.wide { 7 } else { 17 };
            let size = relocation_size as u64;
            let all = size * (self.pointers.len() + imports.len()) as u64;
            dynamic.extend([(tag, rela_at as u64), (tag + 1, all), (tag + 2, size)]);
        }
        dynamic.push((0, 0));
        let end = dynamic_at + dynamic.len() * 2 * word;

        // Android's linker wants to see the dynamic part and its texts as sections too.
        let mut out = Vec::with_capacity(end + 3 * 64);
        // A number with the size of an address.
        let put = |out: &mut Vec<u8>, v: u64| out.extend(&v.to_le_bytes()[..word]);
        out.extend_from_slice(b"\x7fELF");
        out.extend([if class.wide { 2 } else { 1 }, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        out.extend(3u16.to_le_bytes());
        out.extend(self.machine.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        let entry = if self.interpreter.is_some() { code_at as u64 + self.entry } else { 0 };
        put(&mut out, entry);
        put(&mut out, head as u64);
        put(&mut out, end as u64);
        // Flags. Those of 32-bit Arm have the version of its rules for calls.
        out.extend(if class.wide { 0u32 } else { 0x0500_0200 }.to_le_bytes());
        let section_size = if class.wide { 64 } else { 40 };
        for n in [head as u16, program_size as u16, phnum as u16, section_size, 3, 2] {
            out.extend(n.to_le_bytes());
        }
        let mut segment = |kind: u32, flags: u32, at: usize, len: usize, align: u64| {
            out.extend(kind.to_le_bytes());
            if class.wide {
                out.extend(flags.to_le_bytes());
            }
            for n in [at as u64, at as u64, at as u64, len as u64, len as u64] {
                put(&mut out, n);
            }
            if !class.wide {
                out.extend(flags.to_le_bytes());
            }
            put(&mut out, align);
        };
        segment(PT_PHDR, 4, head, phnum * program_size, 8);
        if !interp.is_empty() {
            segment(PT_INTERP, 4, interp_at, interp.len(), 1);
        }
        segment(PT_LOAD, 5, 0, code_at + self.code.len(), 0x10000);
        segment(PT_LOAD, 6, data_at, end - data_at, 0x10000);
        segment(PT_DYNAMIC, 6, dynamic_at, end - dynamic_at, 8);

        out.extend_from_slice(&interp);
        out.resize(symtab_at + symbol_size, 0);
        for (name, _) in &imports {
            Entry { name: *name as u32, info: 1 << 4 | 2, ..Entry::default() }.write(class, &mut out);
        }
        for (_, name, at, size, kind, in_data) in &symbols {
            let entry = Entry {
                name: *name as u32,
                value: at + if *in_data { data_at } else { code_at } as u64,
                size: *size,
                // Global, and any section that is not "undefined".
                info: 1 << 4 | kind,
                section: 1,
            };
            entry.write(class, &mut out);
        }
        // The bloom filter lets everything through.
        for n in [buckets, first as u32, 1, 0] {
            out.extend(n.to_le_bytes());
        }
        put(&mut out, u64::MAX);
        for b in 0..buckets {
            let start = symbols.iter().position(|s| s.0 % buckets == b).map_or(0, |i| i + first);
            out.extend((start as u32).to_le_bytes());
        }
        for (i, s) in symbols.iter().enumerate() {
            let last = symbols.get(i + 1).is_none_or(|n| n.0 % buckets != s.0 % buckets);
            out.extend((s.0 & !1 | last as u32).to_le_bytes());
        }
        out.resize(old_hash_at, 0);
        // One bucket, the number of symbols, the first one, and for each symbol the next.
        let count = (first + symbols.len()) as u32;
        for n in [1, count, u32::from(count > 1)] {
            out.extend(n.to_le_bytes());
        }
        for i in 0..count {
            out.extend(if i == 0 || i + 1 == count { 0 } else { i + 1 }.to_le_bytes());
        }
        out.extend_from_slice(&strings);
        out.resize(rela_at, 0);
        for (at, to) in &self.pointers {
            // The start of the library plus the last number.
            put(&mut out, data_at as u64 + at);
            put(&mut out, super::relative(self.machine));
            if class.wide {
                put(&mut out, data_at as u64 + to);
            }
        }
        for (i, (_, at)) in imports.iter().enumerate() {
            let (kind, symbol) = (super::address_of(self.machine), 1 + i as u64);
            put(&mut out, data_at as u64 + at);
            put(&mut out, if class.wide { symbol << 32 | kind } else { symbol << 8 | kind });
            if class.wide {
                put(&mut out, 0);
            }
        }
        out.resize(code_at, 0);
        out.extend_from_slice(&self.code);
        out.resize(data_at, 0);
        out.extend_from_slice(&self.data);
        if !class.wide {
            for (at, to) in &self.pointers {
                let place = data_at + *at as usize;
                out[place..place + 4].copy_from_slice(&(data_at as u32 + *to as u32).to_le_bytes());
            }
        }
        out.resize(dynamic_at, 0);
        for (tag, value) in &dynamic {
            put(&mut out, *tag);
            put(&mut out, *value);
        }
        out.resize(end + section_size as usize, 0);
        for (kind, at, len, link, entry) in
            [(6u32, dynamic_at, end - dynamic_at, 2u32, 2 * word as u64), (3, strtab_at, strings.len(), 0, 0)]
        {
            // No name, the type, flags, address, place, size, link, information, alignment and size of an entry.
            out.extend(0u32.to_le_bytes());
            out.extend(kind.to_le_bytes());
            for n in [2, at as u64, at as u64, len as u64] {
                put(&mut out, n);
            }
            out.extend(link.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            for n in [1, entry] {
                put(&mut out, n);
            }
        }
        out
    }
}
