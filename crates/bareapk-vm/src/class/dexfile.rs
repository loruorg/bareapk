//! A DEX file that classes are loaded from, with tables for what its indexes stand for.

use std::path::Path;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::*};
use std::sync::{Arc, OnceLock};

use bareapk_dex::Dex;

use super::{Class, Field, Method};
use crate::mem::sys;

/// An index of the instruction formats has 16 bits, so each table has at most this many entries that code can name.
const SMALL: usize = 0x1_0000;

/// Answers for the indexes of one file. All start as zero, which means that nobody has asked yet. The tables have fixed
/// places after each other, so the interpreter needs one pointer for all of them.
#[repr(C)]
pub(crate) struct Tables {
    /// Offset of a plain instance field in its object.
    pub instance: [AtomicU32; SMALL],
    /// Place of a plain static field of an initialized class, from the start of the range.
    pub statics: [AtomicU32; SMALL],
    pub methods: [AtomicPtr<Method>; SMALL],
    pub fields: [AtomicPtr<Field>; SMALL],
    pub types: [AtomicPtr<Class>; SMALL],
    pub protos: [AtomicU32; SMALL],
    /// The strings of the file, because a file can have more of them than of the others.
    pub strings: AtomicPtr<AtomicU32>,
}

/// Bytes that nobody changes as long as the runtime lives.
pub enum Bytes {
    Mapped(bareapk_mem::MappedFile),
    /// A part of a mapped file that starts at a multiple of 4.
    Part(Arc<bareapk_mem::MappedFile>, std::ops::Range<usize>),
    Unpacked(bareapk_mem::Unpacked),
    /// Words, so the start is aligned.
    Owned(Vec<u32>, usize),
}

impl Bytes {
    pub fn map(path: &Path) -> std::io::Result<Bytes> {
        // Files of the image and of installed apps do not change while they are open.
        bareapk_mem::MappedFile::open(path).map(Bytes::Mapped)
    }

    pub fn copy(bytes: &[u8]) -> Bytes {
        let mut words = vec![0u32; bytes.len().div_ceil(4)];
        bytemuck::cast_slice_mut(&mut words)[..bytes.len()].copy_from_slice(bytes);
        Bytes::Owned(words, bytes.len())
    }

    pub fn get(&self) -> &[u8] {
        match self {
            Bytes::Mapped(m) => m,
            Bytes::Part(m, range) => &m[range.clone()],
            Bytes::Unpacked(b) => b.as_ref(),
            Bytes::Owned(w, len) => &bytemuck::cast_slice(w)[..*len],
        }
    }
}

pub struct DexFile {
    /// Borrows from `bytes`, which is never moved or freed before the runtime.
    pub(crate) dex: Dex<'static>,
    /// The path that apps see.
    pub(crate) location: String,
    /// The number in the session, from 1. Zero until the runtime has the file.
    number: AtomicU32,
    tables: *mut Tables,
    strings: Box<[AtomicU32]>,
    /// The class of each type index plus one, or zero.
    class_defs: OnceLock<Box<[u16]>>,
    _bytes: std::sync::Arc<Bytes>,
}

// SAFETY: the tables are atomic and the rest does not change.
unsafe impl Send for DexFile {}
// SAFETY: as above.
unsafe impl Sync for DexFile {}

impl DexFile {
    /// Opens each DEX file of a container.
    pub fn open(bytes: Bytes, location: &str) -> Result<Vec<DexFile>, bareapk_dex::Error> {
        let bytes = std::sync::Arc::new(bytes);
        // SAFETY: each file that is made here holds the bytes, and hands out borrows only for its own lifetime.
        let data: &'static [u8] = unsafe { std::mem::transmute::<&[u8], &'static [u8]>(bytes.get()) };
        let all = Dex::parse_all(data)?;
        let mut files = Vec::with_capacity(all.len());
        for dex in all {
            let size = size_of::<Tables>().next_multiple_of(sys::PAGE);
            let no_memory =
                |_| bareapk_dex::Error::Invalid { what: "no memory for the tables of a file", offset: 0 };
            let tables = sys::reserve(size).map_err(no_memory)?;
            // SAFETY: the range was reserved in the line above. Zeros are valid for each table.
            unsafe { sys::commit_late(tables, size).map_err(no_memory)? };
            bareapk_mem::name_range(tables, size, "tables of DEX files");
            let (tables, strings) = (tables.cast::<Tables>(), zeros(dex.string_count() as usize));
            // SAFETY: the tables were made above. The boxed strings stay where they are when the box moves.
            unsafe { &*tables }.strings.store(strings.as_ptr().cast_mut(), Relaxed);
            files.push(DexFile {
                dex,
                location: location.to_string(),
                number: AtomicU32::new(0),
                tables,
                strings,
                class_defs: OnceLock::new(),
                _bytes: bytes.clone(),
            });
        }
        Ok(files)
    }

    pub(crate) fn number(&self) -> u32 {
        self.number.load(Relaxed)
    }

    pub(crate) fn set_number(&self, number: u32) {
        self.number.store(number, Relaxed);
    }

    #[inline(always)]
    pub(crate) fn tables(&self) -> &Tables {
        // SAFETY: the tables live as long as the file and are only accessed by atomics.
        unsafe { &*self.tables }
    }

    /// The place for the resolved string of an index.
    pub(crate) fn string_slot(&self, index: u32) -> Option<&AtomicU32> {
        self.strings.get(index as usize)
    }

    /// The row in the class table for a type.
    pub(crate) fn class_def_of(&self, ty: u32) -> Option<u32> {
        let table = self.class_defs.get_or_init(|| {
            let mut t = vec![0u16; self.dex.type_count() as usize].into_boxed_slice();
            // The first definition counts, so later ones are written first.
            for i in (0..self.dex.class_count().min(0xffff)).rev() {
                if let Some(slot) = self.dex.class_def_type(i).ok().and_then(|ty| t.get_mut(ty as usize)) {
                    *slot = i as u16 + 1;
                }
            }
            t
        });
        table.get(ty as usize)?.checked_sub(1).map(u32::from)
    }

    /// The row in the class table for a descriptor.
    pub(crate) fn find_class(&self, descriptor: &[u8]) -> Option<u32> {
        self.class_def_of(self.dex.find_type(descriptor)?)
    }

    pub(crate) fn type_slot(&self, index: u32) -> Option<&AtomicPtr<Class>> {
        self.tables().types.get(index as usize)
    }

    pub(crate) fn known_type(&self, index: u32) -> Option<&'static Class> {
        // SAFETY: only classes of the runtime are stored, and they live as long as it.
        unsafe { self.type_slot(index)?.load(Acquire).as_ref() }
    }
}

/// Zeros that the system makes when they are touched, because most files have many strings that nobody asks for.
fn zeros(n: usize) -> Box<[AtomicU32]> {
    let words = Box::into_raw(vec![0u32; n].into_boxed_slice());
    // SAFETY: `AtomicU32` has the size, alignment and bit patterns of `u32`, and the box is the only owner.
    unsafe { Box::from_raw(words as *mut [AtomicU32]) }
}

impl Drop for DexFile {
    fn drop(&mut self) {
        // SAFETY: the tables were reserved with this size, and nobody can use them after the file is gone.
        unsafe { sys::release(self.tables.cast(), size_of::<Tables>().next_multiple_of(sys::PAGE)) }
    }
}
