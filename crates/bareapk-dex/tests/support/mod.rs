//! Writes small DEX files, so the tests need no file from a compiler.

use std::collections::BTreeSet;

/// A handler: a type or nothing, and an address.
pub type Handler = (Option<&'static str>, u32);

pub struct Method {
    pub name: &'static str,
    pub ret: &'static str,
    pub params: &'static [&'static str],
    pub access: u32,
    pub registers: u16,
    pub ins: u16,
    pub code: Vec<u16>,
    /// The first address, the number of units and the handlers.
    pub tries: Vec<(u32, u16, Vec<Handler>)>,
    pub debug: Vec<u8>,
}

pub struct Class {
    pub name: &'static str,
    pub parent: &'static str,
    pub interfaces: &'static [&'static str],
    pub static_fields: Vec<(&'static str, &'static str)>,
    pub fields: Vec<(&'static str, &'static str)>,
    pub methods: Vec<Method>,
    /// Encoded values of the static fields, with their count in front.
    pub static_values: Vec<u8>,
    /// Encoded annotations of the class, each with its visibility byte. The writer gets the index lookup.
    pub annotation: Option<fn(&Index) -> Vec<u8>>,
}

/// Looks up the indexes that code and values need.
pub struct Index {
    pub strings: Vec<String>,
    pub types: Vec<String>,
    pub protos: Vec<(String, Vec<String>)>,
    pub fields: Vec<(String, String, String)>,
    pub methods: Vec<(String, usize, String)>,
}

impl Index {
    pub fn string(&self, s: &str) -> u16 {
        self.strings.iter().position(|x| x == s).expect("a string of the file") as u16
    }
    pub fn ty(&self, s: &str) -> u16 {
        self.types.iter().position(|x| x == s).expect("a type of the file") as u16
    }
}

fn uleb(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            return out.push(b);
        }
        out.push(b | 0x80);
    }
}

fn sleb(out: &mut Vec<u8>, v: i32) {
    assert!((-64..64).contains(&v), "the tests need small numbers only");
    out.push((v & 0x7f) as u8);
}

fn put32(out: &mut [u8], at: usize, v: u32) {
    out[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn align(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn shorty(ty: &str) -> char {
    if ty.starts_with('[') { 'L' } else { ty.chars().next().expect("a type is not empty") }
}

/// Makes a file of version 039. `extra` are strings that only code or annotations use.
pub fn write(classes: &[Class], extra: &[&str]) -> (Vec<u8>, Index) {
    write_with(classes, extra, &[])
}

/// A method of a class that is not in the file: class, name, result and parameters.
pub type Used = (&'static str, &'static str, &'static str, &'static [&'static str]);

/// The same for code that calls methods of other files.
pub fn write_with(classes: &[Class], extra: &[&str], used: &[Used]) -> (Vec<u8>, Index) {
    let mut strings: BTreeSet<String> = extra.iter().map(|s| s.to_string()).collect();
    let mut types: BTreeSet<String> =
        extra.iter().filter(|s| s.starts_with('L')).map(|s| s.to_string()).collect();
    let mut protos: BTreeSet<(String, Vec<String>)> = BTreeSet::new();
    for c in classes {
        types.extend([c.name, c.parent].map(String::from));
        types.extend(c.interfaces.iter().map(|s| s.to_string()));
        for (name, ty) in c.static_fields.iter().chain(&c.fields) {
            strings.insert(name.to_string());
            types.insert(ty.to_string());
        }
        for m in &c.methods {
            strings.insert(m.name.into());
            types.insert(m.ret.into());
            types.extend(m.params.iter().map(|s| s.to_string()));
            types.extend(m.tries.iter().flat_map(|t| &t.2).filter_map(|h| h.0).map(String::from));
            protos.insert((m.ret.into(), m.params.iter().map(|s| s.to_string()).collect()));
            strings.insert(std::iter::once(&m.ret).chain(m.params).map(|t| shorty(t)).collect());
        }
    }
    for (class, name, ret, params) in used {
        strings.insert(name.to_string());
        types.extend([class, ret].map(|t| t.to_string()));
        types.extend(params.iter().map(|t| t.to_string()));
        protos.insert((ret.to_string(), params.iter().map(|t| t.to_string()).collect()));
        strings.insert(std::iter::once(ret).chain(*params).map(|t| shorty(t)).collect());
    }
    strings.extend(types.iter().cloned());
    let mut ix = Index {
        strings: strings.into_iter().collect(),
        types: types.into_iter().collect(),
        protos: protos.into_iter().collect(),
        fields: Vec::new(),
        methods: Vec::new(),
    };
    for c in classes {
        for (name, ty) in c.static_fields.iter().chain(&c.fields) {
            ix.fields.push((c.name.into(), name.to_string(), ty.to_string()));
        }
        for m in &c.methods {
            let proto = (m.ret.to_string(), m.params.iter().map(|s| s.to_string()).collect());
            let proto = ix.protos.iter().position(|p| *p == proto).expect("was put in above");
            ix.methods.push((c.name.into(), proto, m.name.into()));
        }
    }
    for (class, name, ret, params) in used {
        let proto = (ret.to_string(), params.iter().map(|t| t.to_string()).collect());
        let proto = ix.protos.iter().position(|p| *p == proto).expect("was put in above");
        ix.methods.push((class.to_string(), proto, name.to_string()));
    }
    ix.fields.sort();
    ix.methods.sort_by(|a, b| (&a.0, &a.2, a.1).cmp(&(&b.0, &b.2, b.1)));

    let counts =
        [ix.strings.len(), ix.types.len(), ix.protos.len(), ix.fields.len(), ix.methods.len(), classes.len()];
    let sizes = [4, 4, 12, 8, 8, 32];
    let mut offs = [0; 6];
    let mut at = 0x70;
    for i in 0..6 {
        offs[i] = at;
        at += counts[i] * sizes[i];
    }
    let data_off = at;
    let mut out = vec![0u8; at];
    for (i, s) in ix.strings.iter().enumerate() {
        let here = out.len() as u32;
        put32(&mut out, offs[0] + i * 4, here);
        let units: Vec<u16> = s.encode_utf16().collect();
        uleb(&mut out, units.len() as u32);
        out.extend(bareapk_dex::mutf8::encode(units));
        out.push(0);
    }
    for (i, t) in ix.types.iter().enumerate() {
        put32(&mut out, offs[1] + i * 4, ix.string(t).into());
    }
    let list = |out: &mut Vec<u8>, types: &[u16]| -> u32 {
        if types.is_empty() {
            return 0;
        }
        align(out);
        let here = out.len() as u32;
        out.extend((types.len() as u32).to_le_bytes());
        out.extend(types.iter().flat_map(|t| t.to_le_bytes()));
        here
    };
    for (i, (ret, params)) in ix.protos.iter().enumerate() {
        let short: String = std::iter::once(ret).chain(params).map(|t| shorty(t)).collect();
        let types: Vec<u16> = params.iter().map(|p| ix.ty(p)).collect();
        let params = list(&mut out, &types);
        let row = offs[2] + i * 12;
        put32(&mut out, row, ix.string(&short).into());
        put32(&mut out, row + 4, ix.ty(ret).into());
        put32(&mut out, row + 8, params);
    }
    for (i, (class, name, ty)) in ix.fields.iter().enumerate() {
        put32(&mut out, offs[3] + i * 8, u32::from(ix.ty(class)) | u32::from(ix.ty(ty)) << 16);
        put32(&mut out, offs[3] + i * 8 + 4, ix.string(name).into());
    }
    for (i, (class, proto, name)) in ix.methods.iter().enumerate() {
        put32(&mut out, offs[4] + i * 8, u32::from(ix.ty(class)) | (*proto as u32) << 16);
        put32(&mut out, offs[4] + i * 8 + 4, ix.string(name).into());
    }
    for (i, c) in classes.iter().enumerate() {
        let row = offs[5] + i * 32;
        let interfaces: Vec<u16> = c.interfaces.iter().map(|t| ix.ty(t)).collect();
        let interfaces = list(&mut out, &interfaces);
        let mut data = Vec::new();
        // Private and static methods and constructors are "direct".
        let is_direct = |m: &&Method| m.access & 0x1000a != 0;
        let direct = c.methods.iter().filter(is_direct).count();
        for n in [c.static_fields.len(), c.fields.len(), direct, c.methods.len() - direct] {
            uleb(&mut data, n as u32);
        }
        for (group, access) in [(&c.static_fields, 9), (&c.fields, 1)] {
            let mut indexes: Vec<usize> = group
                .iter()
                .map(|(name, _)| {
                    ix.fields.iter().position(|f| f.0 == c.name && f.1 == *name).expect("a field")
                })
                .collect();
            indexes.sort_unstable();
            let mut last = 0;
            for index in indexes {
                uleb(&mut data, (index - last) as u32);
                uleb(&mut data, access);
                last = index;
            }
        }
        for want in [true, false] {
            let mut methods: Vec<(usize, &Method)> = c
                .methods
                .iter()
                .filter(|m| is_direct(m) == want)
                .map(|m| {
                    (ix.methods.iter().position(|x| x.0 == c.name && x.2 == m.name).expect("a method"), m)
                })
                .collect();
            methods.sort_by_key(|m| m.0);
            let mut last = 0;
            for (index, m) in methods {
                let code = code(&mut out, m, &ix);
                uleb(&mut data, (index - last) as u32);
                uleb(&mut data, m.access);
                uleb(&mut data, code);
                last = index;
            }
        }
        let class_data = out.len() as u32;
        out.extend(data);
        let values = if c.static_values.is_empty() { 0 } else { out.len() as u32 };
        out.extend(&c.static_values);
        let mut annotations = 0;
        if let Some(make) = c.annotation {
            let item = out.len() as u32;
            out.extend(make(&ix));
            align(&mut out);
            let set = out.len() as u32;
            out.extend([1, item].iter().flat_map(|v: &u32| v.to_le_bytes()));
            annotations = out.len() as u32;
            out.extend([set, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
        }
        let none = u32::MAX;
        let fields = [
            ix.ty(c.name).into(),
            1,
            ix.ty(c.parent).into(),
            interfaces,
            none,
            annotations,
            class_data,
            values,
        ];
        for (j, v) in fields.into_iter().enumerate() {
            put32(&mut out, row + j * 4, v);
        }
    }
    align(&mut out);
    let map = out.len() as u32;
    out.extend(0u32.to_le_bytes());
    out[..8].copy_from_slice(b"dex\n039\0");
    let size = out.len() as u32;
    for (at, v) in [(32, size), (36, 0x70), (40, 0x1234_5678), (52, map)] {
        put32(&mut out, at, v);
    }
    for i in 0..6 {
        put32(&mut out, 56 + i * 8, counts[i] as u32);
        put32(&mut out, 60 + i * 8, offs[i] as u32);
    }
    put32(&mut out, 104, size - data_off as u32);
    put32(&mut out, 108, data_off as u32);
    (out, ix)
}

fn code(out: &mut Vec<u8>, m: &Method, ix: &Index) -> u32 {
    if m.code.is_empty() {
        return 0;
    }
    let debug = if m.debug.is_empty() { 0 } else { out.len() as u32 };
    out.extend(&m.debug);
    align(out);
    let here = out.len() as u32;
    for v in [m.registers, m.ins, 0, m.tries.len() as u16] {
        out.extend(v.to_le_bytes());
    }
    out.extend(debug.to_le_bytes());
    out.extend((m.code.len() as u32).to_le_bytes());
    out.extend(m.code.iter().flat_map(|u| u.to_le_bytes()));
    if m.tries.is_empty() {
        return here;
    }
    align(out);
    let mut handlers = Vec::new();
    uleb(&mut handlers, m.tries.len() as u32);
    for (start, count, list) in &m.tries {
        out.extend(start.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend((handlers.len() as u16).to_le_bytes());
        let typed = list.iter().filter(|h| h.0.is_some()).count() as i32;
        sleb(&mut handlers, if typed as usize == list.len() { typed } else { -typed });
        for (ty, address) in list {
            if let Some(ty) = ty {
                uleb(&mut handlers, ix.ty(ty).into());
            }
            uleb(&mut handlers, *address);
        }
    }
    out.extend(handlers);
    here
}

/// The bytes at an address that is a multiple of four, as a file in memory has it.
pub struct Aligned(Vec<u32>, usize);

impl Aligned {
    pub fn new(bytes: &[u8]) -> Self {
        let words = bytes.chunks(4).map(|c| {
            let mut w = [0; 4];
            w[..c.len()].copy_from_slice(c);
            u32::from_ne_bytes(w)
        });
        Aligned(words.collect(), bytes.len())
    }
    pub fn bytes(&self) -> &[u8] {
        &bytemuck::cast_slice(&self.0)[..self.1]
    }
}
