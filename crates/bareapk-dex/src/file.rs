use std::cmp::Ordering;

use crate::class::{ClassData, ClassDef};
use crate::code::Code;
use crate::error::{Error, Result};
use crate::mutf8::{self, DexStr};
use crate::reader::Reader;
use crate::value::{EncodedArray, Value};

/// The index that stands for "none".
pub const NO_INDEX: u32 = u32::MAX;

/// One index table: where it starts and how many entries it has.
#[derive(Clone, Copy, Debug, Default)]
struct Table {
    size: u32,
    off: u32,
}

/// A DEX file in memory.
#[derive(Clone, Copy, Debug)]
pub struct Dex<'a> {
    /// The whole container. All offsets count from its start.
    data: &'a [u8],
    header: usize,
    version: u8,
    strings: Table,
    types: Table,
    protos: Table,
    fields: Table,
    methods: Table,
    classes: Table,
    call_sites: Table,
    handles: Table,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldId {
    pub class: u32,
    pub ty: u32,
    pub name: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodId {
    pub class: u32,
    pub proto: u32,
    pub name: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct ProtoId<'a> {
    pub shorty: u32,
    pub return_type: u32,
    pub params: TypeList<'a>,
}

/// An entry of the method handle table. `kind` has the numbers of the DEX format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodHandleItem {
    pub kind: u16,
    /// A field index for kinds 0 to 3, else a method index.
    pub member: u32,
}

/// Type indexes of parameters, interfaces or exceptions.
#[derive(Clone, Copy, Debug, Default)]
pub struct TypeList<'a>(&'a [u8]);

impl<'a> TypeList<'a> {
    pub fn len(&self) -> usize {
        self.0.len() / 2
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<u32> {
        self.iter().nth(i)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = u32> + Clone + use<'a> {
        self.0.as_chunks::<2>().0.iter().map(|b| u32::from(u16::from_le_bytes(*b)))
    }
}

const HEADER_SIZE: usize = 0x70;
const HEADER_SIZE_41: usize = 0x78;
const MAP_CALL_SITES: u16 = 7;
const MAP_METHOD_HANDLES: u16 = 8;

impl<'a> Dex<'a> {
    /// Opens the first DEX file of `data`.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        Self::parse_at(data, 0)
    }

    /// Opens every DEX file of a container. Before version 041 that is one file.
    pub fn parse_all(data: &'a [u8]) -> Result<Vec<Self>> {
        let mut all = vec![Self::parse(data)?];
        let mut next = all[0].file_size();
        while all[0].version >= 41 && next < data.len() {
            let dex = Self::parse_at(data, next)?;
            next += dex.file_size();
            all.push(dex);
        }
        Ok(all)
    }

    fn parse_at(data: &'a [u8], header: usize) -> Result<Self> {
        let mut r = Reader::new(data, header, "header");
        let magic = r.bytes(8).map_err(|_| Error::NotDex)?;
        if &magic[..4] != b"dex\n" || magic[7] != 0 {
            return Err(Error::NotDex);
        }
        let digits = [magic[4], magic[5], magic[6]];
        let version = match &digits {
            b"035" | b"036" | b"037" | b"038" | b"039" | b"040" | b"041" => {
                digits[2] - b'0' + 30 + (digits[1] - b'3') * 10
            }
            _ => return Err(Error::Version(digits)),
        };
        if !(data.as_ptr() as usize).is_multiple_of(4) || !header.is_multiple_of(4) {
            return Err(Error::Alignment);
        }
        let header_size = if version >= 41 { HEADER_SIZE_41 } else { HEADER_SIZE };
        let mut r = Reader::new(data, header + 32, "header");
        let file_size = r.u32()? as usize;
        if (r.u32()? as usize) < header_size {
            return Err(Error::Invalid { what: "header size", offset: header + 36 });
        }
        if r.u32()? != 0x1234_5678 {
            return Err(Error::ByteOrder);
        }
        if file_size < header_size || header.checked_add(file_size).is_none_or(|end| end > data.len()) {
            return Err(Error::Truncated { what: "file", offset: data.len() });
        }
        r.bytes(8)?;
        let map_off = r.u32()?;
        let mut table = |what: &'static str, entry: usize| -> Result<Table> {
            let t = Table { size: r.u32()?, off: r.u32()? };
            check_table(data, t, what, entry)?;
            Ok(t)
        };
        let strings = table("string table", 4)?;
        let types = table("type table", 4)?;
        let protos = table("prototype table", 12)?;
        let fields = table("field table", 8)?;
        let methods = table("method table", 8)?;
        let classes = table("class table", 32)?;
        if version >= 41 && r.bytes(12).is_ok() {
            let offset = r.u32()? as usize;
            if offset != header {
                return Err(Error::Invalid { what: "header offset in the container", offset: header + 0x74 });
            }
        }
        let mut dex = Dex {
            data,
            header,
            version,
            strings,
            types,
            protos,
            fields,
            methods,
            classes,
            call_sites: Table::default(),
            handles: Table::default(),
        };
        dex.read_map(map_off as usize)?;
        Ok(dex)
    }

    /// Only the map knows where call sites and method handles are.
    fn read_map(&mut self, off: usize) -> Result<()> {
        if off == 0 || self.version < 38 {
            return Ok(());
        }
        let mut r = Reader::new(self.data, off, "map");
        for _ in 0..r.u32()? {
            let kind = r.u16()?;
            r.u16()?;
            let t = Table { size: r.u32()?, off: r.u32()? };
            match kind {
                MAP_CALL_SITES => {
                    check_table(self.data, t, "call site table", 4)?;
                    self.call_sites = t;
                }
                MAP_METHOD_HANDLES => {
                    check_table(self.data, t, "method handle table", 8)?;
                    self.handles = t;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// All bytes that offsets of this file can point to.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    pub fn file_size(&self) -> usize {
        Reader::new(self.data, self.header + 32, "header").u32().unwrap_or(0) as usize
    }

    /// 35 to 41.
    pub fn version(&self) -> u8 {
        self.version
    }

    pub fn checksum(&self) -> u32 {
        Reader::new(self.data, self.header + 8, "header").u32().unwrap_or(0)
    }

    /// The SHA-1 that the file claims to have.
    pub fn signature(&self) -> &'a [u8] {
        &self.data[self.header + 12..self.header + 32]
    }

    /// The Adler-32 of the contents, to compare with [`checksum`](Self::checksum).
    pub fn compute_checksum(&self) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for part in self.data[self.header + 12..self.header + self.file_size()].chunks(5552) {
            for byte in part {
                a += u32::from(*byte);
                b += a;
            }
            a %= 65521;
            b %= 65521;
        }
        b << 16 | a
    }

    pub fn string_count(&self) -> u32 {
        self.strings.size
    }

    pub fn type_count(&self) -> u32 {
        self.types.size
    }

    pub fn proto_count(&self) -> u32 {
        self.protos.size
    }

    pub fn field_count(&self) -> u32 {
        self.fields.size
    }

    pub fn method_count(&self) -> u32 {
        self.methods.size
    }

    pub fn class_count(&self) -> u32 {
        self.classes.size
    }

    pub fn call_site_count(&self) -> u32 {
        self.call_sites.size
    }

    pub fn method_handle_count(&self) -> u32 {
        self.handles.size
    }

    fn entry(&self, t: Table, index: u32, size: usize, what: &'static str) -> Result<Reader<'a>> {
        if index >= t.size {
            return Err(Error::Index { what, index, size: t.size });
        }
        Ok(Reader::new(self.data, t.off as usize + index as usize * size, what))
    }

    pub fn string(&self, index: u32) -> Result<DexStr<'a>> {
        let off = self.entry(self.strings, index, 4, "string")?.u32()? as usize;
        let mut r = Reader::new(self.data, off, "string data");
        let len = r.uleb()?;
        let rest = self.data.get(r.pos()..).ok_or_else(|| r.truncated())?;
        // Each unit takes a byte or more, and only the last byte is zero. So a zero after `len` bytes is the end, and the
        // units are ASCII. Most strings are like that.
        let end = match rest.get(len as usize) {
            Some(0) => len as usize,
            _ => rest.iter().position(|b| *b == 0).ok_or_else(|| r.truncated())?,
        };
        Ok(DexStr::new(&rest[..end], len))
    }

    /// The string of an index that can be [`NO_INDEX`].
    pub fn string_opt(&self, index: u32) -> Result<Option<DexStr<'a>>> {
        if index == NO_INDEX { Ok(None) } else { self.string(index).map(Some) }
    }

    /// The string index of a type's descriptor.
    pub fn type_string(&self, index: u32) -> Result<u32> {
        self.entry(self.types, index, 4, "type")?.u32()
    }

    /// The descriptor of a type, such as `Ljava/lang/String;`.
    pub fn type_name(&self, index: u32) -> Result<DexStr<'a>> {
        self.string(self.type_string(index)?)
    }

    pub fn proto(&self, index: u32) -> Result<ProtoId<'a>> {
        let mut r = self.entry(self.protos, index, 12, "prototype")?;
        let (shorty, return_type, params) = (r.u32()?, r.u32()?, r.u32()?);
        Ok(ProtoId { shorty, return_type, params: self.type_list(params)? })
    }

    pub fn field(&self, index: u32) -> Result<FieldId> {
        let mut r = self.entry(self.fields, index, 8, "field")?;
        Ok(FieldId { class: r.u16()?.into(), ty: r.u16()?.into(), name: r.u32()? })
    }

    pub fn method(&self, index: u32) -> Result<MethodId> {
        let mut r = self.entry(self.methods, index, 8, "method")?;
        Ok(MethodId { class: r.u16()?.into(), proto: r.u16()?.into(), name: r.u32()? })
    }

    pub fn class_def(&self, index: u32) -> Result<ClassDef> {
        let mut r = self.entry(self.classes, index, 32, "class")?;
        Ok(ClassDef {
            class: r.u32()?,
            access: r.u32()?,
            superclass: Some(r.u32()?).filter(|i| *i != NO_INDEX),
            interfaces_off: r.u32()?,
            source_file: r.u32()?,
            annotations_off: r.u32()?,
            class_data_off: r.u32()?,
            static_values_off: r.u32()?,
        })
    }

    pub fn class_defs(&self) -> impl ExactSizeIterator<Item = ClassDef> + use<'a> {
        let dex = *self;
        // The table was checked when the file was opened.
        (0..self.classes.size).map(move |i| dex.class_def(i).unwrap_or_default())
    }

    /// Only the type index of a class, for tables over all classes.
    pub fn class_def_type(&self, index: u32) -> Result<u32> {
        self.entry(self.classes, index, 32, "class")?.u32()
    }

    pub fn type_list(&self, off: u32) -> Result<TypeList<'a>> {
        if off == 0 {
            return Ok(TypeList::default());
        }
        let mut r = Reader::new(self.data, off as usize, "type list");
        let size = r.u32()? as usize;
        Ok(TypeList(r.bytes(size.checked_mul(2).ok_or_else(|| r.truncated())?)?))
    }

    pub fn class_data(&self, class: &ClassDef) -> Result<ClassData<'a>> {
        ClassData::read(self.data, class.class_data_off)
    }

    /// The code at the offset that a [`MethodDef`](crate::MethodDef) has.
    pub fn code(&self, off: u32) -> Result<Code<'a>> {
        Code::read(self.data, off)
    }

    /// The first values of a class's static fields, in the order of the fields.
    pub fn static_values(&self, class: &ClassDef) -> Result<EncodedArray<'a>> {
        EncodedArray::read(self.data, class.static_values_off)
    }

    /// The arguments of a call site: a bootstrap method handle, a name, a type and extra values.
    pub fn call_site(&self, index: u32) -> Result<EncodedArray<'a>> {
        let off = self.entry(self.call_sites, index, 4, "call site")?.u32()?;
        EncodedArray::read(self.data, off)
    }

    /// The prototype of the calls at a call site.
    pub fn call_site_proto(&self, index: u32) -> Result<u32> {
        match self.call_site(index)?.iter().nth(2) {
            Some(Ok(Value::MethodType(proto))) => Ok(proto),
            Some(Err(e)) => Err(e),
            _ => Err(Error::Invalid { what: "call site without a type", offset: index as usize }),
        }
    }

    pub fn method_handle(&self, index: u32) -> Result<MethodHandleItem> {
        let mut r = self.entry(self.handles, index, 8, "method handle")?;
        let kind = r.u16()?;
        if kind > 8 {
            return Err(r.invalid());
        }
        r.u16()?;
        Ok(MethodHandleItem { kind, member: r.u16()?.into() })
    }

    /// Looks a string up by its modified UTF-8 bytes.
    pub fn find_string(&self, bytes: &[u8]) -> Option<u32> {
        search(self.strings.size, |i| self.string(i).map(|s| mutf8::compare(s.as_bytes(), bytes)))
    }

    /// Looks a type up by its descriptor.
    pub fn find_type(&self, descriptor: &[u8]) -> Option<u32> {
        search(self.types.size, |i| self.type_name(i).map(|s| mutf8::compare(s.as_bytes(), descriptor)))
    }

    /// The descriptor of a prototype, such as `(ILjava/lang/String;)V`.
    pub fn proto_name(&self, index: u32) -> Result<String> {
        let proto = self.proto(index)?;
        let mut out = String::from("(");
        for p in proto.params.iter() {
            out.push_str(&self.type_name(p)?.to_str());
        }
        out.push(')');
        out.push_str(&self.type_name(proto.return_type)?.to_str());
        Ok(out)
    }

    /// `Lpackage/Class;->name:Ltype;`
    pub fn field_name(&self, index: u32) -> Result<String> {
        let f = self.field(index)?;
        Ok(format!("{}->{}:{}", self.type_name(f.class)?, self.string(f.name)?, self.type_name(f.ty)?))
    }

    /// `Lpackage/Class;->name(I)V`
    pub fn method_name(&self, index: u32) -> Result<String> {
        let m = self.method(index)?;
        Ok(format!("{}->{}{}", self.type_name(m.class)?, self.string(m.name)?, self.proto_name(m.proto)?))
    }
}

fn check_table(data: &[u8], t: Table, what: &'static str, entry: usize) -> Result<()> {
    let end = (t.size as usize).checked_mul(entry).and_then(|n| n.checked_add(t.off as usize));
    if t.size != 0 && end.is_none_or(|end| end > data.len()) {
        return Err(Error::Truncated { what, offset: t.off as usize });
    }
    Ok(())
}

fn search(size: u32, order: impl Fn(u32) -> Result<Ordering>) -> Option<u32> {
    let (mut low, mut high) = (0, size);
    while low < high {
        let middle = low + (high - low) / 2;
        match order(middle).ok()? {
            Ordering::Equal => return Some(middle),
            Ordering::Less => low = middle + 1,
            Ordering::Greater => high = middle,
        }
    }
    None
}
