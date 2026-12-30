//! Classes, methods and fields as the runtime sees them.

pub(crate) mod at;
pub(crate) mod dexfile;
pub(crate) mod init;
pub(crate) mod link;
pub(crate) mod loader;
pub(crate) mod lookup;
pub(crate) mod mirror;
pub(crate) mod resolve;
pub(crate) mod synth;

use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::*};

use bareapk_dex::{ClassDef, Dex, access, mutf8};

use crate::compiled::CompiledCode;
use crate::object::Ref;
use crate::registry::NativeCode;
use dexfile::DexFile;
use loader::Loader;

/// How far a class is on its way to being usable.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Debug)]
#[repr(u8)]
pub(crate) enum Status {
    /// Its static initializer has not run.
    Linked = 0,
    /// A thread runs the static initializer.
    Initializing = 1,
    Initialized = 2,
    /// The static initializer threw an exception.
    Failed = 3,
}

/// Facts about a class that access flags do not have.
pub(crate) mod flag {
    /// A subclass of `java.lang.ref.Reference`. The low bits of the kind follow.
    pub const SOFT: u32 = 1;
    pub const WEAK: u32 = 2;
    pub const PHANTOM: u32 = 3;
    pub const FINALIZER: u32 = 4;
    pub const REFERENCE: u32 = 7;
    /// Overrides `finalize` with code that does something.
    pub const FINALIZABLE: u32 = 8;
    pub const PRIMITIVE: u32 = 0x10;
    pub const ARRAY: u32 = 0x20;
    pub const STRING: u32 = 0x40;
    pub const CLASS: u32 = 0x80;
    /// Made by `java.lang.reflect.Proxy`.
    pub const PROXY: u32 = 0x100;
    /// Made at run time for Rust code.
    pub const SYNTHETIC: u32 = 0x200;
}

/// Number of superclasses that each class names itself, so most subclass checks are one comparison.
pub const DISPLAY: usize = 8;

/// One interface that a class implements, with the methods of the class for each method of the interface.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Implements {
    pub interface: &'static Class,
    pub methods: &'static [u32],
}

/// A class, an interface, an array type or a primitive type.
///
/// It is created once and lives as long as the runtime, so a `&Class` stays valid as long as the
/// [`Vm`](crate::Vm) that it is borrowed from.
#[repr(C)]
pub struct Class {
    /// The place of this structure in the range of the runtime. The first word of each object has it.
    pub(crate) id: u32,
    /// The `java.lang.Class` object.
    pub(crate) mirror: AtomicU32,
    pub(crate) access: u32,
    pub(crate) flags: u32,
    /// Size of an object in bytes, a multiple of 8. Zero for arrays and strings, whose length is in the object.
    pub(crate) object_size: u32,
    /// The same number once the class is initialized, if `new` needs nothing but memory. Else zero.
    pub(crate) quick_size: AtomicU32,
    /// Where the fields of a subclass can start.
    pub(crate) fields_end: u32,
    pub(crate) vtable_len: u32,
    /// Number of superclasses.
    pub(crate) depth: u32,
    pub(crate) status: AtomicU8,
    /// The letter of a primitive type or of the elements of an array. References have `L`.
    pub(crate) letter: u8,
    pub(crate) display: [u32; DISPLAY],
    pub(crate) superclass: Option<&'static Class>,
    pub(crate) component: Option<&'static Class>,
    pub(crate) array: AtomicPtr<Class>,
    pub(crate) descriptor: &'static [u8],
    pub(crate) loader: &'static Loader,
    pub(crate) dex: Option<&'static DexFile>,
    pub(crate) def: ClassDef,
    pub(crate) def_index: u32,
    pub(crate) direct_count: u32,
    pub(crate) static_count: u32,
    /// Direct methods, then virtual methods.
    pub(crate) methods: &'static [Method],
    pub(crate) fields: &'static [Field],
    pub(crate) interfaces: &'static [&'static Class],
    pub(crate) implements: &'static [Implements],
    /// Ranges of reference fields, as offsets and counts, superclasses included.
    pub(crate) ref_fields: &'static [(u32, u32)],
    /// The same for static fields in the `Class` object.
    pub(crate) static_refs: (u32, u32),
    /// The size of the `Class` object with the static fields.
    pub(crate) mirror_size: u32,
    /// The thread that runs the static initializer.
    pub(crate) init_thread: AtomicU32,
    /// Methods of the table by hash, made when somebody first looks for one.
    pub(crate) by_hash: AtomicPtr<lookup::Index>,
    /// What the maker of a runtime-made class attached to it.
    pub(crate) attached: std::sync::OnceLock<synth::Attached>,
}

/// Offset of the table of virtual methods, which follows the structure.
pub(crate) const VTABLE: usize = size_of::<Class>().next_multiple_of(8);

// SAFETY: fields that change are atomic. All others are written before the class is published.
unsafe impl Send for Class {}
// SAFETY: as above.
unsafe impl Sync for Class {}

/// A field. Static fields live in the `Class` object.
#[repr(C)]
pub struct Field {
    pub(crate) class: AtomicPtr<Class>,
    /// Bytes from the start of the object, or of the `Class` object for a static field.
    pub(crate) offset: u32,
    pub(crate) access: u32,
    /// The index in the DEX file, or an index of names of a runtime-made class.
    pub(crate) index: u32,
    pub(crate) letter: u8,
}

/// How a call reaches a method.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Kind {
    /// Nobody has called it yet, or something about it needs care.
    Slow = 0,
    Bytecode = 1,
    Native = 2,
    Abstract = 3,
    /// Bytecode that has machine code.
    Compiled = 4,
}

/// Facts about a method that access flags do not have. They share the word with the access flags.
pub(crate) mod mflag {
    /// A method of an interface that a class got a copy of.
    pub const COPIED: u32 = 0x0100_0000;
    /// Two interfaces have different code for it.
    pub const CONFLICT: u32 = 0x0200_0000;
    /// Rust code takes the place of what the DEX file has.
    pub const REPLACED: u32 = 0x0400_0000;
    /// Stack traces and caller checks do not see it.
    pub const HIDDEN: u32 = 0x0800_0000;
}

#[repr(C)]
pub struct Method {
    pub(crate) id: u32,
    pub(crate) kind: AtomicU8,
    /// Number of argument words, `this` included.
    pub(crate) ins: u8,
    pub(crate) registers: AtomicU16,
    /// Slot in the table of the class, or in the list of the interface.
    pub(crate) vindex: AtomicU32,
    pub(crate) access: u32,
    /// The code units, if the method has any. Set before the kind says that there is bytecode, like the next field.
    pub(crate) insns: AtomicPtr<u16>,
    /// The tables of the DEX file.
    pub(crate) tables: AtomicPtr<dexfile::Tables>,
    pub(crate) class: AtomicPtr<Class>,
    /// Rust code or guest code of a native method.
    pub(crate) native: AtomicPtr<NativeCode>,
    /// Letters of the return type and of the parameters. References have `L`.
    pub(crate) shorty: &'static [u8],
    /// The index in the DEX file, or in the names of a runtime-made class.
    pub(crate) index: u32,
    pub(crate) hash: u32,
    pub(crate) code_off: u32,
    pub(crate) heat: AtomicU32,
    /// A subclass has another method in its place.
    pub(crate) is_overridden: AtomicBool,
    /// The address of the machine code for calls from machine code, or zero.
    pub(crate) compiled: AtomicU64,
    /// Set before the kind says that there is machine code.
    pub(crate) code: AtomicPtr<CompiledCode>,
}

// SAFETY: fields that change are atomic. The code pointer leads to memory that never changes.
unsafe impl Send for Method {}
// SAFETY: as above.
unsafe impl Sync for Method {}

/// Makes `java.lang.String` out of `Ljava/lang/String;`.
pub(crate) fn dotted(descriptor: &[u8]) -> String {
    let text = mutf8_str(descriptor);
    match descriptor {
        [b'L', ..] => text[1..].trim_end_matches(';').replace('/', "."),
        [b'[', ..] => text.replace('/', "."),
        _ => primitive_name(descriptor[0]).to_string(),
    }
}

pub(crate) fn mutf8_str(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => Cow::Owned(
            char::decode_utf16(mutf8::Units::new(bytes)).map(|c| c.unwrap_or('\u{fffd}')).collect(),
        ),
    }
}

/// The name of a type in Java source code, such as `int[]`.
pub(crate) fn source_name(descriptor: &[u8]) -> String {
    let depth = descriptor.iter().take_while(|c| **c == b'[').count();
    dotted(&descriptor[depth..]) + &"[]".repeat(depth)
}

pub(crate) fn primitive_name(letter: u8) -> &'static str {
    match letter {
        b'Z' => "boolean",
        b'B' => "byte",
        b'C' => "char",
        b'S' => "short",
        b'I' => "int",
        b'J' => "long",
        b'F' => "float",
        b'D' => "double",
        _ => "void",
    }
}

impl Class {
    /// The name as Java writes it: `java.lang.String`, `[I`, `int`.
    pub fn name(&self) -> String {
        dotted(self.descriptor)
    }

    /// The descriptor in modified UTF-8: `Ljava/lang/String;`.
    pub fn descriptor(&self) -> &[u8] {
        self.descriptor
    }

    pub fn superclass(&self) -> Option<&Class> {
        self.superclass
    }

    /// The interfaces that the class names itself.
    pub fn interfaces(&self) -> &[&Class] {
        self.interfaces
    }

    /// The type of the elements, if this is an array type.
    pub fn component(&self) -> Option<&Class> {
        self.component
    }

    /// Access flags as the DEX file has them, see [`bareapk_dex::access`].
    pub fn access_flags(&self) -> u32 {
        self.access
    }

    pub fn is_interface(&self) -> bool {
        self.access & access::INTERFACE != 0
    }

    pub fn is_abstract(&self) -> bool {
        self.access & access::ABSTRACT != 0
    }

    pub fn is_array(&self) -> bool {
        self.flags & flag::ARRAY != 0
    }

    pub fn is_primitive(&self) -> bool {
        self.flags & flag::PRIMITIVE != 0
    }

    pub(crate) fn is_string(&self) -> bool {
        self.flags & flag::STRING != 0
    }

    /// Methods that the class declares: constructors, static and private methods first.
    pub fn declared_methods(&self) -> &[Method] {
        self.methods
    }

    /// Fields that the class declares, static ones first.
    pub fn declared_fields(&self) -> &[Field] {
        self.fields
    }

    #[inline(always)]
    pub(crate) fn status(&self) -> Status {
        match self.status.load(Acquire) {
            0 => Status::Linked,
            1 => Status::Initializing,
            2 => Status::Initialized,
            _ => Status::Failed,
        }
    }

    #[inline(always)]
    pub(crate) fn is_initialized(&self) -> bool {
        self.status.load(Acquire) == Status::Initialized as u8
    }

    /// The `java.lang.Class` object.
    #[inline(always)]
    pub fn object(&self) -> Ref {
        Ref::from_offset(self.mirror.load(Relaxed))
    }

    #[inline(always)]
    pub(crate) fn vtable(&self) -> &[u32] {
        // SAFETY: the linker puts `vtable_len` entries behind each class.
        unsafe {
            let table = std::ptr::from_ref(self).cast::<u8>().add(VTABLE).cast::<u32>();
            std::slice::from_raw_parts(table, self.vtable_len as usize)
        }
    }

    /// True if a value of this class can be used where `other` is expected.
    #[inline]
    pub fn is_subclass_of(&self, other: &Class) -> bool {
        if std::ptr::eq(self, other) {
            return true;
        }
        if (other.depth as usize) < DISPLAY
            && other.flags & (flag::ARRAY | flag::PRIMITIVE) == 0
            && !other.is_interface()
        {
            return self.display[other.depth as usize] == other.id && self.flags & flag::PRIMITIVE == 0;
        }
        self.is_subclass_slow(other)
    }

    #[inline(never)]
    fn is_subclass_slow(&self, other: &Class) -> bool {
        if other.is_interface() {
            return self.implements.iter().any(|i| i.interface.id == other.id);
        }
        if let (Some(a), Some(b)) = (self.component, other.component) {
            return !a.is_primitive() && !b.is_primitive() && a.is_subclass_of(b);
        }
        let mut up = self.superclass;
        while let Some(c) = up {
            if c.id == other.id {
                return true;
            }
            up = c.superclass;
        }
        false
    }

    /// The package part of the descriptor, for access checks.
    pub(crate) fn package(&self) -> &[u8] {
        let end = self.descriptor.iter().rposition(|c| *c == b'/').unwrap_or(0);
        &self.descriptor[..end]
    }

    pub(crate) fn same_package(&self, other: &Class) -> bool {
        std::ptr::eq(self.loader, other.loader) && self.package() == other.package()
    }

    /// The DEX file, for classes that come from one.
    pub(crate) fn dex(&self) -> Option<&'static Dex<'static>> {
        self.dex.map(|d| &d.dex)
    }

    pub(crate) fn source_file(&self) -> Option<String> {
        self.dex()?.string_opt(self.def.source_file).ok()?.map(|s| s.to_string())
    }
}

impl fmt::Debug for Class {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

impl PartialEq for Class {
    fn eq(&self, other: &Class) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for Class {}

impl Field {
    pub fn class(&self) -> &Class {
        // SAFETY: the linker stores the class before anybody can get the field.
        unsafe { &*self.class.load(Relaxed) }
    }

    pub fn name(&self) -> Cow<'_, str> {
        match self.class().dex() {
            Some(dex) => {
                dex.field(self.index).and_then(|f| dex.string(f.name)).map_or("?".into(), |s| s.to_str())
            }
            None => synth::field_name(self),
        }
    }

    /// The descriptor of the type, such as `[I`.
    pub fn descriptor(&self) -> &[u8] {
        match self.class().dex() {
            Some(dex) => {
                dex.field(self.index).and_then(|f| dex.type_name(f.ty)).map_or(b"?", |s| s.as_bytes())
            }
            None => synth::field_type(self),
        }
    }

    pub fn access_flags(&self) -> u32 {
        self.access
    }

    pub fn is_static(&self) -> bool {
        self.access & access::STATIC != 0
    }

    pub fn is_volatile(&self) -> bool {
        self.access & access::VOLATILE != 0
    }

    /// Bytes from the start of the object, or of the `Class` object if the field is static.
    pub fn offset(&self) -> u32 {
        self.offset
    }
}

impl fmt::Debug for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.class().name(), self.name())
    }
}

impl Method {
    /// The class that declares the method.
    #[inline(always)]
    pub fn class(&self) -> &Class {
        self.class_static()
    }

    #[inline(always)]
    pub(crate) fn class_static(&self) -> &'static Class {
        // SAFETY: the linker stores the class before anybody can get the method.
        unsafe { &*self.class.load(Relaxed) }
    }

    pub fn name(&self) -> Cow<'_, str> {
        match self.class().dex() {
            Some(dex) => {
                dex.method(self.index).and_then(|m| dex.string(m.name)).map_or("?".into(), |s| s.to_str())
            }
            None => synth::method_name(self),
        }
    }

    /// The name in modified UTF-8.
    pub(crate) fn name_bytes(&self) -> &'static [u8] {
        match self.class().dex() {
            Some(dex) => {
                dex.method(self.index).and_then(|m| dex.string(m.name)).map_or(b"?", |s| s.as_bytes())
            }
            None => synth::method_name_bytes(self),
        }
    }

    /// The descriptor, such as `(ILjava/lang/String;)V`.
    pub fn descriptor(&self) -> String {
        match self.class().dex() {
            Some(dex) => {
                dex.method(self.index).and_then(|m| dex.proto_name(m.proto)).unwrap_or_else(|_| "?".into())
            }
            None => synth::method_descriptor(self),
        }
    }

    /// Descriptors of the parameters, then of the return type.
    pub(crate) fn types(&self) -> (Vec<&'static [u8]>, &'static [u8]) {
        let Some(dex) = self.class().dex() else { return synth::method_types(self) };
        let read = || -> bareapk_dex::Result<_> {
            let proto = dex.proto(dex.method(self.index)?.proto)?;
            let params = proto.params.iter().map(|t| dex.type_name(t).map(|n| n.as_bytes()));
            Ok((params.collect::<Result<Vec<_>, _>>()?, dex.type_name(proto.return_type)?.as_bytes()))
        };
        read().unwrap_or((Vec::new(), b"V"))
    }

    /// The letters of the return type and the parameters, `this` not included. References have `L`.
    pub fn shorty(&self) -> &[u8] {
        self.shorty
    }

    pub fn access_flags(&self) -> u32 {
        self.access & 0xff_ffff
    }

    pub fn is_static(&self) -> bool {
        self.access & access::STATIC != 0
    }

    pub fn is_native(&self) -> bool {
        self.access & access::NATIVE != 0
    }

    pub fn is_abstract(&self) -> bool {
        self.access & access::ABSTRACT != 0
    }

    pub fn is_constructor(&self) -> bool {
        self.access & access::CONSTRUCTOR != 0
    }

    /// True for methods that are found through the class of the object.
    pub(crate) fn is_virtual(&self) -> bool {
        self.access & (access::STATIC | access::PRIVATE | access::CONSTRUCTOR) == 0
    }

    #[inline(always)]
    pub(crate) fn kind(&self) -> u8 {
        self.kind.load(Acquire)
    }

    pub(crate) fn code(&self) -> Option<bareapk_dex::Code<'static>> {
        self.class().dex()?.code(self.code_off).ok()
    }

    /// The source line of a position in the code.
    pub(crate) fn line(&self, pc: u32) -> Option<u32> {
        let dex = self.class().dex()?;
        dex.debug_info(self.code()?.debug_info_off).ok()??.line_at(pc).ok()?
    }

    /// `java.lang.Object.wait(JI)V`, for messages.
    pub fn full_name(&self) -> String {
        format!("{}.{}{}", self.class().name(), self.name(), self.descriptor())
    }

    pub(crate) fn same_signature(&self, other: &Method) -> bool {
        if self.hash != other.hash || self.shorty != other.shorty {
            return false;
        }
        if let (Some(a), Some(b)) = (self.class().dex, other.class().dex)
            && std::ptr::eq(a, b)
            && let (Ok(x), Ok(y)) = (a.dex.method(self.index), b.dex.method(other.index))
        {
            return x.name == y.name && x.proto == y.proto;
        }
        self.name_bytes() == other.name_bytes() && self.types() == other.types()
    }
}

impl fmt::Debug for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.full_name())
    }
}

impl PartialEq for Method {
    fn eq(&self, other: &Method) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for Method {}
