//! What the indexes in the code of a method stand for, as far as the runtime knows it already. Nothing here runs Java code.

use std::sync::atomic::Ordering::*;

use bareapk_dex::{Code, Dex, Insn, access};

use super::helper::call;
use crate::Env;
use crate::class::at::tables;
use crate::class::dexfile::DexFile;
use crate::class::resolve::Call;
use crate::class::{Class, Kind, Method, flag, mflag};
use crate::mem::space::Space;
use crate::object::Ref;

/// A method with bytecode.
#[derive(Clone, Copy)]
pub struct Source {
    pub method: &'static Method,
    file: &'static DexFile,
}

/// Where a field is, and how code gets to it.
#[derive(Clone, Copy, Debug)]
pub struct FieldPlace {
    /// The class that declares the field.
    pub class: &'static Class,
    /// Bytes from the start of the object. For a static field, from the start of the memory of the runtime.
    pub offset: u32,
    /// The same for a static field from the start of the `Class` object.
    pub inside: u32,
    pub letter: u8,
    pub volatile: bool,
    /// The class of a static field, if its static initializer may still have to run.
    pub start: Option<u32>,
}

/// Facts about a class.
#[derive(Clone, Copy, Debug)]
pub struct TypeFacts {
    pub id: u32,
    /// The `Class` object.
    pub object: u32,
    pub ready: bool,
    /// Bytes of an object, if `new` needs nothing but memory. Else zero.
    pub quick_size: u32,
    /// The number of superclasses, if one look at [`CLASS_SUPERS`](super::layout::CLASS_SUPERS) tells if a class is a
    /// subclass.
    pub depth: Option<u32>,
    /// The type of the elements of an array, or `L`.
    pub letter: u8,
    pub is_array: bool,
    pub is_primitive: bool,
}

pub fn facts(class: &Class) -> TypeFacts {
    let special = class.flags & (flag::ARRAY | flag::PRIMITIVE) != 0 || class.is_interface();
    TypeFacts {
        id: class.id,
        object: class.object().offset(),
        ready: class.is_initialized(),
        quick_size: if class.is_initialized() { class.quick_size.load(Acquire) } else { 0 },
        depth: Some(class.depth).filter(|d| !special && (*d as usize) < super::layout::DISPLAY),
        letter: class.letter,
        is_array: class.is_array(),
        is_primitive: class.is_primitive(),
    }
}

/// True if a call of the method always reaches this one, because no class can have another one in its place.
pub fn is_exact(method: &Method) -> bool {
    let class = method.class_static();
    !method.is_virtual()
        || method.vindex.load(Relaxed) == u32::MAX
        || !method.is_of_interface() && (method.access | class.access) & access::FINAL != 0
}

impl Source {
    /// None if the method has no bytecode that the runtime has checked.
    pub fn new(method: &'static Method) -> Option<Source> {
        let has_code = [Kind::Bytecode, Kind::Compiled].iter().any(|k| *k as u8 == method.kind());
        Some(Source { method, file: method.class_static().file().filter(|_| has_code)? })
    }

    pub fn code(&self) -> Option<Code<'static>> {
        self.method.code()
    }

    pub fn dex(&self) -> &'static Dex<'static> {
        &self.file.dex
    }

    /// The number of argument words, the object included.
    pub fn words(&self) -> u16 {
        self.method.ins.into()
    }

    /// The class of an index, if code has used it.
    pub fn class(&self, index: u32) -> Option<&'static Class> {
        self.file.known_type(index)
    }

    fn space(&self) -> &'static Space {
        tables(self.method).space()
    }

    /// The string of an index. It stays at its place.
    pub fn string(&self, index: u32) -> Option<u32> {
        Some(self.file.tables().string(index)?.load(Acquire)).filter(|s| *s != 0)
    }

    /// The same if all sessions that map the image of the app have the string at its place.
    pub fn kept_string(&self, index: u32) -> Option<u32> {
        self.string(index).filter(|s| self.space().is_object_in_image(*s))
    }

    /// The place of the word with the string of an index. Sessions with the same files have it at the same one.
    pub fn string_place(&self, index: u32) -> Option<u32> {
        let word = self.file.tables().string(index)?;
        Some(self.space().offset_of(std::ptr::from_ref(word)))
    }

    /// The method of an index, if it fits the kind of the call.
    pub fn target(&self, index: u32, how: u32) -> Option<&'static Method> {
        let m = self.file.tables().method(index)?.get()?;
        if m.is_static() != (how == call::STATIC) {
            return None;
        }
        match how {
            call::SUPER => self.super_target(m),
            call::INTERFACE => (m.class().is_interface() || m.class().parent().is_none()).then_some(m),
            _ => Some(m),
        }
    }

    fn super_target(&self, m: &'static Method) -> Option<&'static Method> {
        if !m.is_virtual() || m.class().is_interface() && m.access & mflag::COPIED == 0 {
            return Some(m);
        }
        let slot = m.vindex.load(Relaxed);
        Some(self.method.class_static().parent().filter(|s| slot < s.vtable_len)?.vtable_method(slot))
    }

    /// The field of an index, if plain code may access it in this way.
    pub fn field(&self, index: u32, is_static: bool, write: bool) -> Option<FieldPlace> {
        let f = self.file.tables().field(index)?.field()?;
        // Writing a final field of another class throws.
        let foreign = f.is_final() && !std::ptr::eq(f.class(), self.method.class());
        if f.is_static() != is_static || write && foreign {
            return None;
        }
        let class = f.class_static();
        Some(FieldPlace {
            class,
            inside: f.offset,
            offset: f.offset + if is_static { class.object().offset() } else { 0 },
            letter: f.letter(),
            volatile: f.is_volatile(),
            start: (is_static && !class.is_initialized()).then_some(class.id),
        })
    }
}

impl crate::Vm {
    /// The methods that run bytecode, of all classes that are linked now.
    pub fn linked_methods(&self) -> Vec<&'static Method> {
        let classes = self.classes().clone();
        let all = classes.into_iter().filter(|c| c.dex().is_some()).flat_map(|c| c.methods());
        all.filter(|m| m.runs_bytecode()).collect()
    }
}

/// What the counter of a method says.
#[derive(Clone, Copy, Debug)]
pub struct Counted {
    /// How often the interpreter has noted the method.
    pub noted: u32,
    /// How often it has run the method, three at most. Only a session counts that which can leave an image of its app and has
    /// none.
    pub runs: u32,
}

impl Counted {
    fn read(counter: u32) -> Counted {
        Counted { noted: counter & !super::RUNS & !super::ASKED, runs: (counter & super::RUNS).count_ones() }
    }
}

impl crate::Vm {
    /// The methods that the interpreter has counted, if somebody wants them. The start image has many more, and this reads
    /// only their counters, so their pages do not come into the memory of the session.
    pub fn counted_methods(&self, is_wanted: impl Fn(Counted) -> bool) -> Vec<(&'static Method, Counted)> {
        let classes = self.classes().clone();
        let mut found = Vec::new();
        for class in classes.into_iter().filter(|c| c.dex().is_some()) {
            let methods = class.methods();
            for (method, counter) in methods.iter().zip(Method::counters(methods)) {
                let counter = counter.load(Relaxed);
                let counted = Counted::read(counter);
                if counter != 0 && is_wanted(counted) && method.runs_bytecode() {
                    found.push((method, counted));
                }
            }
        }
        found
    }

    /// True if the image of an app can have code for the method: it belongs to the app, or to a class of the start image.
    pub fn can_have_code_ahead(&self, method: &Method) -> bool {
        let class = method.class();
        class.id < self.space().image_end() || !class.loader().is_boot()
    }

    /// The method that a class declares with bytecode of its own, if it has one.
    pub fn bytecode_of(
        &self,
        class: &'static Class,
        name: &str,
        descriptor: &str,
    ) -> Option<&'static Method> {
        let method = class.find_own_method(name, descriptor)?;
        (method.code_off != 0 && !method.is_native() && method.native().is_none()).then_some(method)
    }
}

impl Env {
    /// The class with a descriptor as a `java.lang.ClassLoader` sees it, linked and not initialized. Null stands for the boot
    /// loader. None if there is no such class.
    pub fn link_class(&self, loader: Ref, descriptor: &str) -> Option<&'static Class> {
        let found = self.loader_of_object(loader).and_then(|l| self.load(l, descriptor.as_bytes()));
        if found.is_err() {
            self.exception.set(Ref::NULL);
        }
        found.ok().flatten()
    }

    /// Looks up everything that the code of a method names, without running static initializers. The result has the methods
    /// that it calls, as far as they are certain. What cannot be found stays unknown, and the code fails when it gets there.
    pub fn resolve_all(&self, method: &'static Method) -> Vec<&'static Method> {
        let mut called = Vec::new();
        if method.kind() == Kind::Slow as u8 && !method.is_native() && self.prepare(method).is_err() {
            self.exception.set(Ref::NULL);
        }
        let Some(source) = Source::new(method) else { return called };
        let from = method.class_static();
        let mut pc = 0;
        let Some(code) = source.code() else { return called };
        while let Ok(i) = Insn::decode(code.insns, pc) {
            pc += i.units();
            let done = match i.code {
                0x1a | 0x1b => self.resolve_string(source.file, i.index).map(|_| ()),
                0x1c | 0x1f | 0x20 | 0x22..=0x25 => self.resolve_type(from, i.index).map(|_| ()),
                0x52..=0x5f => self.resolve_field(from, i.index, false, i.code >= 0x59).map(|_| ()),
                0x60..=0x6d => self.lookup_field(from, i.index).map(|_| ()),
                0x6e..=0x72 | 0x74..=0x78 => {
                    let call = match if i.code >= 0x74 { i.code - 6 } else { i.code } {
                        0x6e => Call::Virtual,
                        0x6f => Call::Super,
                        0x70 => Call::Direct,
                        0x71 => Call::Static,
                        _ => Call::Interface,
                    };
                    let found = self
                        .resolve_method(from, i.index, call)
                        .and_then(|m| if call == Call::Super { self.select_super(from, m) } else { Ok(m) });
                    found.and_then(|m| {
                        // A native method gets its code here if the runtime has it.
                        let has_code = !m.is_abstract() && (!m.is_native() || m.native().is_some());
                        if m.kind() == Kind::Slow as u8 && has_code {
                            self.prepare(m)?;
                        }
                        called.push(m);
                        Ok(())
                    })
                }
                _ => Ok(()),
            };
            if done.is_err() {
                self.exception.set(Ref::NULL);
            }
        }
        called
    }
}

impl crate::Vm {
    /// True if all sessions that run the code of an app have the class, with its object, at the same place.
    pub fn is_in_image(&self, class: &Class) -> bool {
        self.space().is_in_image(class)
    }

    /// True if sessions with the same files have the class at the same place as soon as they have linked it.
    pub fn can_be_kept(&self, class: &Class) -> bool {
        class.is_from_file() && self.space().has_fixed_place(class)
    }

    /// True if the static initializer of the class has run in the start image, so no session runs it.
    pub fn is_started_in_image(&self, class: &Class) -> bool {
        self.space().is_started_in_image(class)
    }
}

impl Class {
    /// True if the class comes from a DEX file. Others are made by the runtime, like those of arrays.
    pub fn is_from_file(&self) -> bool {
        self.dex().is_some()
    }

    /// The number of the class, which is its offset in the memory of the runtime.
    pub fn number(&self) -> u32 {
        self.id
    }

    /// True for classes of the platform, whose methods do what their documentation says.
    pub fn is_from_platform(&self) -> bool {
        self.loader().is_boot()
    }
}

impl Method {
    /// The slot in the tables of classes, for a method that is not [exact](is_exact).
    pub fn slot(&self) -> u32 {
        self.vindex.load(Relaxed)
    }

    /// True if objects have the method in a list for the interface, and not in the table of their class. A class has copies
    /// of the default methods that it inherits, and those are in its table.
    pub fn is_of_interface(&self) -> bool {
        self.class_static().is_interface() && self.access & mflag::COPIED == 0
    }

    /// True if no class that exists has another method in its place. That can change at any time.
    pub fn is_only(&self) -> bool {
        !self.is_overridden.load(Relaxed)
    }

    /// How often the interpreter has noted the method. It goes on while the method waits for the compiler.
    pub fn heat(&self) -> u32 {
        self.counter().load(Relaxed) & !super::RUNS
    }

    /// The same without the mark that somebody has asked for code.
    pub fn times_noted(&self) -> u32 {
        self.heat() & !super::ASKED
    }

    /// Notes that the interpreter runs the method, for the image of the app.
    #[inline(always)]
    pub(crate) fn mark_run(&self) {
        let counter = self.counter();
        let runs = counter.load(Relaxed) & super::RUNS;
        if runs != super::RUNS {
            // Two threads can set the same bit. Then one run is lost, and nothing else.
            counter.fetch_or((runs >> 1 | 1 << 31) & super::RUNS, Relaxed);
        }
    }

    /// Lets the interpreter count from the start again.
    pub(super) fn forget_heat(&self) {
        self.counter().fetch_and(super::RUNS, Relaxed);
    }

    /// The offset of its machine code, if it has any.
    pub fn machine_code(&self) -> Option<u32> {
        (self.kind() == Kind::Compiled as u8).then(|| self.compiled.load(Acquire))
    }

    /// Units of bytecode.
    pub fn code_units(&self) -> usize {
        self.code().map_or(0, |c| c.insns.len())
    }

    /// The number of the method, which is its offset in the memory of the runtime.
    pub fn number(&self) -> u32 {
        self.id
    }

    /// True if machine code can call the function of the native method on its own.
    pub fn is_plain_native(&self) -> bool {
        self.kind() == Kind::Native as u8 && self.access & access::SYNCHRONIZED == 0
    }
}
