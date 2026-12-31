//! A DEX file that classes are loaded from, with tables for what its indexes stand for.

use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::*};

use bareapk_dex::{Code, Dex, Error};

use super::at::Later;
use super::boot::BootFile;
use super::parts::Parts;
use super::{Class, Field, Method};
use crate::mem::space::{HEAP_START, Space};
use crate::mem::sys;

/// What the indexes of one file stand for. All entries start as zero, which means that nobody has asked yet.
///
/// The entries of fields follow this structure, and those of methods lie in front of it, the first one last. So the
/// interpreter needs one address for both. Behind the fields come the types, prototypes and strings, and the rows of the
/// class table by type. All of it lies in the range of the runtime and has no addresses.
#[repr(C, align(64))]
pub(crate) struct Tables {
    methods: u32,
    fields: u32,
    types: List<Later<Class>>,
    protos: List<AtomicU32>,
    strings: List<AtomicU32>,
    /// The class of each type plus one, or zero.
    defs: List<AtomicU16>,
    /// Not zero when the list above is complete.
    defs_ready: AtomicU32,
}

type AtomicU16 = std::sync::atomic::AtomicU16;

/// A list at some bytes behind the structure.
#[repr(C)]
struct List<T> {
    start: u32,
    len: u32,
    of: PhantomData<T>,
}

/// What code needs of a field.
#[repr(C)]
pub(crate) struct FieldEntry {
    /// For a plain instance field, its offset in the object. For a plain static field of an initialized class, its place in
    /// the range. Those are never below the start of the heap, which no offset reaches.
    place: AtomicU32,
    field: Later<Field>,
}

impl FieldEntry {
    /// The offset of an instance field, or zero.
    #[inline(always)]
    pub fn instance(&self) -> u32 {
        let place = self.place.load(Relaxed);
        if place < HEAP_START { place } else { 0 }
    }

    /// The place of a static field, or zero.
    #[inline(always)]
    pub fn fixed(&self) -> u32 {
        let place = self.place.load(Acquire);
        if place >= HEAP_START { place } else { 0 }
    }

    pub fn set_place(&self, place: u32) {
        self.place.store(place, Release);
    }

    pub fn field(&self) -> Option<&'static Field> {
        self.field.get()
    }

    pub fn set_field(&self, field: &'static Field) {
        self.field.set(field);
    }
}

const HEAD: usize = size_of::<Tables>();

impl Tables {
    /// The empty head for a file, the bytes in front of it, and the bytes from its start to the end of the last table.
    fn plan(dex: &Dex<'_>) -> (Tables, usize, usize) {
        let (methods, fields) = (dex.method_count(), dex.field_count());
        let before = (methods as usize * 4).next_multiple_of(align_of::<Tables>());
        let mut end = HEAD + fields as usize * size_of::<FieldEntry>();
        let mut list = |count: u32, size: usize| {
            let start = end as u32;
            end = (end + count as usize * size).next_multiple_of(4);
            (start, count)
        };
        let (types, protos, strings) =
            (list(dex.type_count(), 4), list(dex.proto_count(), 4), list(dex.string_count(), 4));
        let defs = list(dex.type_count(), 2);
        let head = Tables {
            methods,
            fields,
            types: types.into(),
            protos: protos.into(),
            strings: strings.into(),
            defs: defs.into(),
            defs_ready: AtomicU32::new(0),
        };
        (head, before, end)
    }

    /// Makes the tables of a file, with room for each of its indexes.
    fn new(space: &Space, dex: &Dex<'_>) -> std::io::Result<&'static Tables> {
        let (head, before, end) = Tables::plan(dex);
        let memory = space.add_zeros(before + end)?;
        // SAFETY: the memory is new and starts at a page, and there is room for the structure behind the methods. Zeros are
        // valid for all lists.
        unsafe {
            let p = memory.add(before).cast::<Tables>();
            p.write(head);
            Ok(&*p)
        }
    }

    /// The tables of a file in a start image that has those of the files in front of it up to `next`. None if they are for
    /// another file.
    fn ahead(space: &Space, dex: &Dex<'_>, next: &mut u32, end: u32) -> Option<&'static Tables> {
        let (head, before, len) = Tables::plan(dex);
        let place = *next + before as u32;
        *next = u32::try_from((*next as usize + before + len).next_multiple_of(sys::PAGE)).ok()?;
        if *next > end {
            return None;
        }
        // SAFETY: the section of the image has these bytes, and any contents are valid.
        let there: &'static Tables = unsafe { &*space.at(place).cast() };
        let counts = |t: &Tables| [t.methods, t.fields, t.types.len, t.protos.len, t.strings.len, t.defs.len];
        let starts = |t: &Tables| [t.types.start, t.protos.start, t.strings.start, t.defs.start];
        (counts(there) == counts(&head) && starts(there) == starts(&head)).then_some(there)
    }

    /// An address at some bytes from this structure, in the same block of memory.
    #[inline(always)]
    fn near<T>(&self, bytes: isize) -> *const T {
        // The space has exposed its whole range.
        std::ptr::with_exposed_provenance(std::ptr::from_ref(self).addr().wrapping_add_signed(bytes))
    }

    #[inline(always)]
    fn entry<T>(&self, list: &List<T>, index: u32) -> Option<&'static T> {
        // SAFETY: `new` made room for `len` entries there, and the tables live as long as the runtime.
        (index < list.len).then(|| unsafe {
            &*self.near::<T>(list.start as isize + index as isize * size_of::<T>() as isize)
        })
    }

    /// Forgets the places of the static fields of some classes, so that code asks for them again and starts the class.
    pub fn forget_statics(&self, is_meant: impl Fn(&Class) -> bool) {
        for entry in (0..self.fields).filter_map(|i| self.field(i)) {
            if entry.fixed() != 0 && entry.field().is_some_and(|f| is_meant(f.class())) {
                entry.set_place(0);
            }
        }
    }

    pub fn method(&self, index: u32) -> Option<&'static Later<Method>> {
        // SAFETY: the index is in the table.
        (index < self.methods).then(|| unsafe { self.method_unchecked(index) })
    }

    pub fn field(&self, index: u32) -> Option<&'static FieldEntry> {
        // SAFETY: as above.
        (index < self.fields).then(|| unsafe { self.field_unchecked(index) })
    }

    pub fn ty(&self, index: u32) -> Option<&'static Later<Class>> {
        self.entry(&self.types, index)
    }

    pub fn proto(&self, index: u32) -> Option<&'static AtomicU32> {
        self.entry(&self.protos, index)
    }

    pub fn string(&self, index: u32) -> Option<&'static AtomicU32> {
        self.entry(&self.strings, index)
    }

    /// # Safety
    /// The file has a method with this index.
    #[inline(always)]
    pub unsafe fn method_unchecked(&self, index: u32) -> &'static Later<Method> {
        debug_assert!(index < self.methods);
        // SAFETY: `new` made room for the entry, and the tables live as long as the runtime.
        unsafe { &*self.near((index as isize + 1) * -4) }
    }

    /// # Safety
    /// The file has a field with this index.
    #[inline(always)]
    pub unsafe fn field_unchecked(&self, index: u32) -> &'static FieldEntry {
        debug_assert!(index < self.fields);
        // SAFETY: as above.
        unsafe { &*self.near(HEAD as isize + index as isize * size_of::<FieldEntry>() as isize) }
    }
}

impl<T> From<(u32, u32)> for List<T> {
    fn from((start, len): (u32, u32)) -> List<T> {
        List { start, len, of: PhantomData }
    }
}

pub struct DexFile {
    /// Its bytes lie in the memory range of the runtime, and stay there.
    pub(crate) dex: Dex<'static>,
    /// The name in the folder of the platform. Empty for the files of apps.
    pub(crate) name: String,
    /// The path that apps see.
    pub(crate) location: String,
    /// The number in the session, from 1. Zero until the runtime has the file.
    number: AtomicU32,
    tables: &'static Tables,
    /// The code that `dex` does not have.
    parts: Option<Arc<Parts>>,
}

/// Why a method has no code to run.
pub(crate) enum NoCode {
    Damaged(Error),
    /// The part with the code is not there.
    Missing(String),
}

impl DexFile {
    /// Opens each DEX file of a container that lies in the range.
    pub(crate) fn open(space: &Space, data: &'static [u8], location: &str) -> Result<Vec<DexFile>, Error> {
        Dex::parse_all(data)?.into_iter().map(|dex| DexFile::new(space, dex, location)).collect()
    }

    pub(crate) fn new(space: &Space, dex: Dex<'static>, location: &str) -> Result<DexFile, Error> {
        let no_memory = |_| Error::Invalid { what: "no memory for the tables of a file", offset: 0 };
        Ok(DexFile::with(Tables::new(space, &dex).map_err(no_memory)?, dex, location))
    }

    pub(crate) fn of_boot(space: &Space, file: BootFile) -> Result<DexFile, Error> {
        let BootFile { dex, name, location, parts } = file;
        Ok(DexFile { name, parts, ..DexFile::new(space, dex, &location)? })
    }

    /// A file whose tables have a certain place, for the maker of app classes.
    pub(crate) fn placed(space: &Space, data: &'static [u8], tables: u32) -> Result<DexFile, Error> {
        let dex = Dex::parse(data)?;
        let (head, before, len) = Tables::plan(&dex);
        let no_place = |_| Error::Invalid { what: "no place for the tables of a file", offset: 0 };
        let start =
            tables.checked_sub(before as u32).ok_or(Error::Invalid { what: "the place", offset: 0 })?;
        space.place_zeros(start, before + len).map_err(no_place)?;
        let p = space.at(tables).cast::<Tables>();
        // SAFETY: the memory is new, has the length for the tables, and the place is one that `new` has chosen once.
        let there: &'static Tables = unsafe {
            p.write(head);
            &*p
        };
        Ok(DexFile::with(there, dex, "an app"))
    }

    /// The boot files with the tables that a start image has between `next` and `end`. None if it is not for these files.
    pub(crate) fn ahead(
        space: &Space,
        files: Vec<BootFile>,
        mut next: u32,
        end: u32,
    ) -> Option<Vec<DexFile>> {
        let with = |BootFile { dex, name, location, parts }| {
            let tables = Tables::ahead(space, &dex, &mut next, end)?;
            Some(DexFile { name, parts, ..DexFile::with(tables, dex, &location) })
        };
        files.into_iter().map(with).collect()
    }

    fn with(tables: &'static Tables, dex: Dex<'static>, location: &str) -> DexFile {
        let (location, number) = (location.to_string(), AtomicU32::new(0));
        DexFile { dex, name: String::new(), location, number, tables, parts: None }
    }

    /// The code item at an offset. If the file has parts, this can wait for a server.
    pub(crate) fn code(&self, off: u32) -> Result<Code<'static>, NoCode> {
        let code = self.dex.code(off).map_err(NoCode::Damaged)?;
        if !code.insns.is_empty() {
            return Ok(code);
        }
        match &self.parts {
            Some(parts) => parts.code(off).map_err(NoCode::Missing),
            // The compiler never makes a method without instructions, so somebody has cut this one.
            None if !self.name.is_empty() => Err(NoCode::Missing(format!(
                "{} has no code at {off}, and there are no parts for it",
                self.name
            ))),
            None => Ok(code),
        }
    }

    pub(crate) fn has_parts(&self) -> bool {
        self.parts.is_some()
    }

    /// Whether the code item at an offset lies in a part.
    pub(crate) fn lacks(&self, off: u32) -> bool {
        self.has_parts() && self.dex.code(off).is_ok_and(|code| code.insns.is_empty())
    }

    pub(crate) fn number(&self) -> u32 {
        self.number.load(Relaxed)
    }

    pub(crate) fn set_number(&self, number: u32) {
        self.number.store(number, Relaxed);
    }

    #[inline(always)]
    pub(crate) fn tables(&self) -> &'static Tables {
        self.tables
    }

    /// The row in the class table for a type.
    pub(crate) fn class_def_of(&self, ty: u32) -> Option<u32> {
        let t = self.tables;
        if t.defs_ready.load(Acquire) == 0 {
            // The first definition counts, so later ones are written first. Threads that do this at the same time write the
            // same, but one could still see what the other replaces later. So only one does it at a time.
            static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            if t.defs_ready.load(Acquire) == 0 {
                for i in (0..self.dex.class_count().min(0xffff)).rev() {
                    if let Some(slot) = self.dex.class_def_type(i).ok().and_then(|ty| t.entry(&t.defs, ty)) {
                        slot.store(i as u16 + 1, Relaxed);
                    }
                }
                t.defs_ready.store(1, Release);
            }
        }
        t.entry(&t.defs, ty)?.load(Relaxed).checked_sub(1).map(u32::from)
    }

    /// The row in the class table for a descriptor.
    pub(crate) fn find_class(&self, descriptor: &[u8]) -> Option<u32> {
        self.class_def_of(self.dex.find_type(descriptor)?)
    }

    pub(crate) fn known_type(&self, index: u32) -> Option<&'static Class> {
        self.tables.ty(index)?.get()
    }
}
