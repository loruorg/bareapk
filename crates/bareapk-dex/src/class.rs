use crate::error::Result;
use crate::reader::Reader;

/// Access flags as the DEX format has them.
pub mod access {
    pub const PUBLIC: u32 = 0x1;
    pub const PRIVATE: u32 = 0x2;
    pub const PROTECTED: u32 = 0x4;
    pub const STATIC: u32 = 0x8;
    pub const FINAL: u32 = 0x10;
    pub const SYNCHRONIZED: u32 = 0x20;
    pub const VOLATILE: u32 = 0x40;
    pub const BRIDGE: u32 = 0x40;
    pub const TRANSIENT: u32 = 0x80;
    pub const VARARGS: u32 = 0x80;
    pub const NATIVE: u32 = 0x100;
    pub const INTERFACE: u32 = 0x200;
    pub const ABSTRACT: u32 = 0x400;
    pub const STRICT: u32 = 0x800;
    pub const SYNTHETIC: u32 = 0x1000;
    pub const ANNOTATION: u32 = 0x2000;
    pub const ENUM: u32 = 0x4000;
    pub const CONSTRUCTOR: u32 = 0x10000;
    pub const DECLARED_SYNCHRONIZED: u32 = 0x20000;
}

/// A row of the class table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClassDef {
    /// The type index of the class.
    pub class: u32,
    pub access: u32,
    pub superclass: Option<u32>,
    pub interfaces_off: u32,
    /// A string index, or [`NO_INDEX`](crate::NO_INDEX).
    pub source_file: u32,
    pub annotations_off: u32,
    pub class_data_off: u32,
    pub static_values_off: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldDef {
    pub index: u32,
    pub access: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodDef {
    pub index: u32,
    pub access: u32,
    /// Zero for abstract and native methods.
    pub code_off: u32,
}

/// The members that a class declares. Each iterator decodes them again.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClassData<'a> {
    data: &'a [u8],
    pub static_fields: u32,
    pub instance_fields: u32,
    pub direct_methods: u32,
    pub virtual_methods: u32,
    start: usize,
}

impl<'a> ClassData<'a> {
    pub(crate) fn read(data: &'a [u8], off: u32) -> Result<Self> {
        if off == 0 {
            return Ok(ClassData::default());
        }
        let mut r = Reader::new(data, off as usize, "class data");
        let (static_fields, instance_fields) = (r.uleb()?, r.uleb()?);
        let (direct_methods, virtual_methods) = (r.uleb()?, r.uleb()?);
        // Each field takes two bytes at least and each method three. This also limits what a reader allocates.
        let fields = u64::from(static_fields) + u64::from(instance_fields);
        let methods = u64::from(direct_methods) + u64::from(virtual_methods);
        if fields * 2 + methods * 3 > (data.len() - r.pos()) as u64 {
            return Err(r.truncated());
        }
        Ok(ClassData {
            data,
            static_fields,
            instance_fields,
            direct_methods,
            virtual_methods,
            start: r.pos(),
        })
    }

    /// Static fields first, then instance fields.
    pub fn fields(&self) -> impl Iterator<Item = Result<FieldDef>> + use<'a> {
        let mut r = Reader::new(self.data, self.start, "class data");
        let (first, total) = (self.static_fields, self.static_fields + self.instance_fields);
        let mut index = 0u32;
        (0..total).map(move |i| {
            if i == first {
                index = 0;
            }
            index = index.wrapping_add(r.uleb()?);
            Ok(FieldDef { index, access: r.uleb()? })
        })
    }

    /// Direct methods first (static, private and constructors), then virtual ones.
    pub fn methods(&self) -> Result<impl Iterator<Item = Result<MethodDef>> + use<'a>> {
        let mut r = Reader::new(self.data, self.start, "class data");
        for _ in 0..(self.static_fields + self.instance_fields) * 2 {
            r.uleb()?;
        }
        let (first, total) = (self.direct_methods, self.direct_methods + self.virtual_methods);
        let mut index = 0u32;
        Ok((0..total).map(move |i| {
            if i == first {
                index = 0;
            }
            index = index.wrapping_add(r.uleb()?);
            Ok(MethodDef { index, access: r.uleb()?, code_off: r.uleb()? })
        }))
    }
}
