//! Classes, methods and fields as the runtime sees them.

pub(crate) mod at;
pub(crate) mod boot;
mod defaults;
pub(crate) mod dexfile;
pub(crate) mod init;
pub(crate) mod link;
pub(crate) mod loader;
pub(crate) mod lookup;
pub(crate) mod mirror;
pub(crate) mod parts;
pub(crate) mod resolve;
pub(crate) mod rest;
pub(crate) mod synth;
pub(crate) mod unpacked;

use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU16, AtomicU32, Ordering::*};

use bareapk_dex::{ClassDef, Dex, access, mutf8};

use crate::mem::space::{HEAP_START, HEAT_START, META_START};
use crate::object::{CLASS_WORD, Ref};
use crate::registry::NativeCode;
use at::{At, Later, Many};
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
pub(crate) struct Implements {
    interface: At<Class>,
    methods: Many<u32>,
}

impl Implements {
    pub fn new(interface: &'static Class, methods: &'static [u32]) -> Implements {
        Implements { interface: At::of(Some(interface)), methods: Many::of(methods) }
    }

    /// Only for a row in the range.
    #[inline(always)]
    pub fn interface(&self) -> &'static Class {
        self.interface.get().expect("each row names its interface")
    }

    #[inline(always)]
    pub fn methods(&self) -> &'static [u32] {
        self.methods.get()
    }
}

/// A class, an interface, an array type or a primitive type.
///
/// It is created once and lives as long as the runtime, so a `&Class` stays valid as long as the
/// [`Vm`](crate::Vm) that it is borrowed from.
///
/// It has no addresses, only offsets in the memory range of the runtime and numbers in the tables of the session. So a
/// class in a start image is the same for all sessions.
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
    /// The number of its loader in the session.
    loader: AtomicU16,
    pub(crate) display: [u32; DISPLAY],
    superclass: At<Class>,
    pub(crate) component: At<Class>,
    /// The type of arrays with elements of this class.
    pub(crate) array: Later<Class>,
    /// The number of its DEX file in the session, or zero.
    file: u32,
    descriptor: Many<u8>,
    pub(crate) def_index: u32,
    pub(crate) direct_count: u32,
    pub(crate) static_count: u32,
    /// The size of the `Class` object with the static fields.
    pub(crate) mirror_size: u32,
    /// Direct methods, then virtual methods.
    methods: Many<Method>,
    fields: Many<Field>,
    interfaces: Many<At<Class>>,
    implements: Many<Implements>,
    /// Ranges of reference fields, as offsets and counts, superclasses included.
    ref_fields: Many<(u32, u32)>,
    /// The same for static fields in the `Class` object.
    pub(crate) static_refs: (u32, u32),
    /// The thread that runs the static initializer.
    pub(crate) init_thread: AtomicU32,
    /// Methods of the table by hash, made when somebody first looks for one.
    pub(crate) by_hash: Later<lookup::Index>,
    /// Where the address of what the maker of a runtime-made class attached is kept.
    attached: At<AtomicPtr<synth::Attached>>,
}

/// A class that the linker still works on. It has normal references, and becomes a [`Class`] when it is complete.
pub(crate) struct Draft {
    pub access: u32,
    pub flags: u32,
    pub object_size: u32,
    pub fields_end: u32,
    pub letter: u8,
    pub initialized: bool,
    pub superclass: Option<&'static Class>,
    pub component: Option<&'static Class>,
    pub descriptor: &'static [u8],
    pub loader: &'static Loader,
    pub dex: Option<&'static DexFile>,
    pub def_index: u32,
    pub direct_count: u32,
    pub static_count: u32,
    pub fields: &'static [Field],
    pub interfaces: Vec<&'static Class>,
    pub implements: &'static [Implements],
    pub ref_fields: &'static [(u32, u32)],
    pub static_refs: (u32, u32),
    pub mirror_size: u32,
    pub attached: Option<synth::Attached>,
}

/// Offset of the table of virtual methods, which follows the structure.
pub(crate) const VTABLE: usize = size_of::<Class>().next_multiple_of(8);

// SAFETY: fields that change are atomic. All others are written before the class is published.
unsafe impl Send for Class {}
// SAFETY: as above.
unsafe impl Sync for Class {}

/// A field. Static fields live in the `Class` object. Like all class data it has no addresses.
#[repr(C)]
pub struct Field {
    /// The offset of its class, which has none yet when its fields are made.
    class: Later<Class>,
    /// Bytes from the start of the object, or of the `Class` object for a static field.
    pub(crate) offset: u32,
    /// The access flags, and above them the letter of the type.
    bits: u32,
    /// The index in the DEX file, or an index of names of a runtime-made class.
    pub(crate) index: u32,
}

const _: () = assert!(size_of::<Field>() == 16);
/// The first bit of the letter in the flags of a field.
const LETTER: u32 = 24;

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

/// A method. It has no addresses, only offsets in the range, so one in a start image is the same for all sessions. What
/// counts calls is at another place, see [`Method::counter`].
#[repr(C)]
pub struct Method {
    /// The place of this structure in the range.
    pub(crate) id: u32,
    pub(crate) kind: AtomicU8,
    /// Number of argument words, `this` included.
    pub(crate) ins: u8,
    pub(crate) registers: AtomicU16,
    /// Slot in the table of the class, or in the list of the interface.
    pub(crate) vindex: AtomicU32,
    pub(crate) access: u32,
    class: Later<Class>,
    /// The offset of the code units, if the method has any. Set before the kind says that there is bytecode, like the next
    /// field.
    pub(crate) insns: AtomicU32,
    /// The offset of the [tables](dexfile::Tables) of the DEX file.
    pub(crate) tables: AtomicU32,
    /// The offset of the word with the address of the Rust code or guest code, or zero.
    pub(crate) native: AtomicU32,
    /// Letters of the return type and of the parameters. References have `L`.
    letters: Many<u8>,
    /// The index in the DEX file, or in the names of a runtime-made class.
    pub(crate) index: u32,
    pub(crate) hash: u32,
    pub(crate) code_off: u32,
    /// The offset of the machine code for calls from machine code. Without any, it is [`LEAVE`](crate::mem::space::LEAVE).
    pub(crate) compiled: AtomicU32,
    /// The number of the [`Unit`](crate::compiled::Unit). Set before the kind says that there is machine code.
    pub(crate) unit: AtomicU32,
    /// A subclass has another method in its place.
    pub(crate) is_overridden: AtomicBool,
    /// Of the machine code. Set before the kind says that there is some.
    pub(crate) has_loop: AtomicBool,
    /// Without a name for these bytes they would have old contents of the stack, also in the start image.
    pub(crate) zeros: [u8; 2],
}

/// The table of counters has one for this many bytes of class data.
pub(crate) const METHOD_SIZE: u32 = 64;
const _: () = assert!(size_of::<Method>() == METHOD_SIZE as usize);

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
        dotted(self.desc())
    }

    /// The descriptor in modified UTF-8: `Ljava/lang/String;`.
    pub fn descriptor(&self) -> &[u8] {
        self.descriptor.get()
    }

    pub fn superclass(&self) -> Option<&Class> {
        self.superclass.get()
    }

    /// The interfaces that the class names itself.
    pub fn interfaces(&self) -> impl ExactSizeIterator<Item = &Class> + use<'_> {
        self.own_interfaces().map(|i| -> &Class { i })
    }

    /// The type of the elements, if this is an array type.
    pub fn component(&self) -> Option<&Class> {
        self.component.get()
    }

    // The same for the runtime itself, which knows that classes live as long as it.

    #[inline(always)]
    pub(crate) fn desc(&self) -> &'static [u8] {
        self.descriptor.get()
    }

    #[inline(always)]
    pub(crate) fn parent(&self) -> Option<&'static Class> {
        self.superclass.get()
    }

    #[inline(always)]
    pub(crate) fn element(&self) -> Option<&'static Class> {
        self.component.get()
    }

    pub(crate) fn own_interfaces(&self) -> impl ExactSizeIterator<Item = &'static Class> + use<> {
        self.interfaces.get().iter().map(|i| i.get().expect("only classes are in the list"))
    }

    #[inline(always)]
    pub(crate) fn rows(&self) -> &'static [Implements] {
        self.implements.get()
    }

    #[inline(always)]
    pub(crate) fn methods(&self) -> &'static [Method] {
        self.methods.get()
    }

    /// Its own methods, and its copies of the default methods of interfaces. A copy names the interface as its class, and has a
    /// kind of its own. Classes below have the same copies again.
    pub(crate) fn methods_and_copies(&self) -> impl Iterator<Item = &'static Method> {
        let table = (0..self.vtable_len).map(|slot| self.vtable_method(slot));
        self.methods().iter().chain(table.filter(|m| m.access & mflag::COPIED != 0))
    }

    /// The methods of this class and of those above it that a class below has to give code.
    pub(crate) fn without_code(&self) -> impl Iterator<Item = &'static Method> {
        (0..self.vtable_len).map(|slot| self.vtable_method(slot)).filter(|m| m.is_abstract())
    }

    /// The methods that have a slot in the table, or in the list of an interface.
    pub(crate) fn virtual_methods(&self) -> &'static [Method] {
        &self.methods()[self.direct_count as usize..]
    }

    pub(crate) fn direct_methods(&self) -> &'static [Method] {
        &self.methods()[..self.direct_count as usize]
    }

    #[inline(always)]
    pub(crate) fn fields(&self) -> &'static [Field] {
        self.fields.get()
    }

    #[inline(always)]
    pub(crate) fn ref_fields(&self) -> &'static [(u32, u32)] {
        self.ref_fields.get()
    }

    #[inline(always)]
    pub(crate) fn loader(&self) -> &'static Loader {
        at::tables(self)
            .loader(self.loader.load(Relaxed))
            .expect("the loader of a class is in the table of the session")
    }

    /// The DEX file that the class comes from. Arrays, primitive types and classes made at run time have none.
    #[inline(always)]
    pub(crate) fn file(&self) -> Option<&'static DexFile> {
        at::tables(self).file(self.file)
    }

    /// The number of the DEX file in the session, or zero.
    pub(crate) fn file_number(&self) -> u32 {
        self.file
    }

    /// True for a class of the loader that has the image of an app.
    pub(crate) fn is_of_app_image(&self) -> bool {
        u32::from(self.loader.load(Relaxed)) == at::APP_LOADER
    }

    /// Forgets what belongs to the maker of an image, which has linked the class and not started it.
    pub(crate) fn forget_maker(&self) {
        self.status.store(Status::Linked as u8, Relaxed);
        self.quick_size.store(0, Relaxed);
        self.init_thread.store(0, Relaxed);
    }

    /// The row in the class table of the DEX file.
    pub(crate) fn def(&self) -> Option<ClassDef> {
        self.dex()?.class_def(self.def_index).ok()
    }

    pub(crate) fn attached(&self) -> Option<&'static synth::Attached> {
        // SAFETY: the linker stores what it keeps as long as the runtime.
        self.attached.get().and_then(|a| unsafe { a.load(Acquire).as_ref() })
    }

    /// Changes what is attached. The class has had something before, which the maker of a start image attached.
    pub(crate) fn attach(&self, there: &'static synth::Attached) {
        if let Some(word) = self.attached.get() {
            word.store(std::ptr::from_ref(there).cast_mut(), Release);
        }
    }

    /// Forgets what is attached, because it has an address of this process.
    pub(crate) fn detach(&self) {
        if let Some(word) = self.attached.get() {
            word.store(std::ptr::null_mut(), Release);
        }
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
        self.methods()
    }

    /// Fields that the class declares, static ones first.
    pub fn declared_fields(&self) -> &[Field] {
        self.fields()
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
            return self.rows().iter().any(|i| i.interface().id == other.id);
        }
        if let (Some(a), Some(b)) = (self.element(), other.element()) {
            return !a.is_primitive() && !b.is_primitive() && a.is_subclass_of(b);
        }
        let mut up = self.parent();
        while let Some(c) = up {
            if c.id == other.id {
                return true;
            }
            up = c.parent();
        }
        false
    }

    /// The package part of the descriptor, for access checks.
    pub(crate) fn package(&self) -> &[u8] {
        let descriptor = self.desc();
        let end = descriptor.iter().rposition(|c| *c == b'/').unwrap_or(0);
        &descriptor[..end]
    }

    pub(crate) fn same_package(&self, other: &Class) -> bool {
        self.loader.load(Relaxed) == other.loader.load(Relaxed) && self.package() == other.package()
    }

    /// The DEX file, for classes that come from one.
    pub(crate) fn dex(&self) -> Option<&'static Dex<'static>> {
        self.file().map(|d| &d.dex)
    }

    pub(crate) fn source_file(&self) -> Option<String> {
        self.dex()?.string_opt(self.def()?.source_file).ok()?.map(|s| s.to_string())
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
    /// A field that belongs to no class yet.
    pub(crate) fn new(offset: u32, access: u32, index: u32, letter: u8) -> Field {
        Field { class: Later::none(), offset, bits: access & 0xff_ffff | u32::from(letter) << LETTER, index }
    }

    pub fn class(&self) -> &Class {
        self.class_static()
    }

    #[inline(always)]
    pub(crate) fn class_static(&self) -> &'static Class {
        self.class.get().expect("the linker stores the class before anybody can get the field")
    }

    /// The letter of the type. References have `L`.
    #[inline(always)]
    pub fn letter(&self) -> u8 {
        (self.bits >> LETTER) as u8
    }

    pub fn name(&self) -> Cow<'_, str> {
        match self.class().dex() {
            Some(dex) => {
                dex.field(self.index).and_then(|f| dex.string(f.name)).map_or("?".into(), |s| s.to_str())
            }
            None => synth::field_name(self).into(),
        }
    }

    /// The name as modified UTF-8.
    pub(crate) fn name_bytes(&self) -> &[u8] {
        match self.class().dex() {
            Some(dex) => {
                dex.field(self.index).and_then(|f| dex.string(f.name)).map_or(b"?", |s| s.as_bytes())
            }
            None => synth::field_name(self).as_bytes(),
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
        self.bits & 0xff_ffff
    }

    pub fn is_static(&self) -> bool {
        self.bits & access::STATIC != 0
    }

    pub fn is_volatile(&self) -> bool {
        self.bits & access::VOLATILE != 0
    }

    pub(crate) fn is_final(&self) -> bool {
        self.bits & access::FINAL != 0
    }

    /// True for the field of `java.lang.Object` that names the class. The number in it is the one of a [`Class`], which is no
    /// Java object.
    pub(crate) fn is_class_word(&self) -> bool {
        self.offset == CLASS_WORD && !self.is_static()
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
        self.class.get().expect("the linker stores the class before anybody can get the method")
    }

    /// The code of a native method, if somebody has given it one.
    #[inline(always)]
    pub(crate) fn native(&self) -> Option<&'static NativeCode> {
        let at = self.native.load(Acquire);
        // SAFETY: the offset leads to a word of the session with an address of code that lives as long as the runtime.
        (at != 0).then(|| unsafe { &*(*at::address::<AtomicPtr<NativeCode>, _>(self, at)).load(Acquire) })
    }

    /// Counts calls. It changes often, and pages with methods should stay as they are in the start image. So it lies in a
    /// table of the session.
    #[inline(always)]
    pub(crate) fn counter(&self) -> &'static AtomicU32 {
        // SAFETY: methods lie at least their size apart, so each has a word of its own, and the space makes the table usable
        // together with class data.
        unsafe { &*self.counter_of(self.id) }
    }

    #[inline(always)]
    fn counter_of(&self, id: u32) -> *const AtomicU32 {
        let at = if id < HEAP_START {
            HEAT_START + (id - META_START) / METHOD_SIZE * 4
        } else {
            at::tables(self).counter_apart(id)
        };
        at::address(self, at)
    }

    /// The counters of all methods of a class, in their order. This does not read the methods.
    pub(crate) fn counters(methods: &'static [Method]) -> &'static [AtomicU32] {
        let Some(first) = methods.first() else { return &[] };
        // SAFETY: the number of a method is its place, and the methods of a class lie side by side, so their words do too.
        unsafe { std::slice::from_raw_parts(first.counter_of(at::offset_of(first)), methods.len()) }
    }

    /// True if it runs bytecode, and neither native code nor Rust code that takes the place of the bytecode.
    pub(crate) fn runs_bytecode(&self) -> bool {
        self.code_off != 0 && !self.is_native() && self.native().is_none()
    }

    /// Notes that a subclass has another method in its place.
    pub(crate) fn note_overridden(&self) {
        // Most methods of the start image have the mark already, and then its pages stay clean.
        if !self.is_overridden.load(Relaxed) {
            self.is_overridden.store(true, Relaxed);
        }
    }

    /// The first code unit, or null.
    #[inline(always)]
    pub(crate) fn insns(&self) -> *const u16 {
        match self.insns.load(Relaxed) {
            0 => std::ptr::null(),
            at => at::address(self, at),
        }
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
        self.letters()
    }

    #[inline(always)]
    pub(crate) fn letters(&self) -> &'static [u8] {
        self.letters.get()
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
        self.class().file()?.code(self.code_off).ok()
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
        if self.hash != other.hash || self.letters() != other.letters() {
            return false;
        }
        let (this, that) = (self.named(), other.named());
        if let (Some(a), Some(b)) = (this.class().file(), that.class().file())
            && std::ptr::eq(a, b)
            && let (Ok(x), Ok(y)) = (a.dex.method(this.index), b.dex.method(that.index))
        {
            return x.name == y.name && x.proto == y.proto;
        }
        this.name_bytes() == that.name_bytes() && this.types() == that.types()
    }

    /// The method that has the name and the types: the original for a method of a runtime-made class.
    fn named(&self) -> &Method {
        let mut named = self;
        while named.class().file().is_none()
            && let Some(origin) = synth::origin(named)
        {
            named = origin;
        }
        named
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
