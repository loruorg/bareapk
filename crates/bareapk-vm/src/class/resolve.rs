//! What the indexes in code stand for. Each answer is stored in the tables of the DEX file.

use std::sync::atomic::Ordering::*;

use bareapk_dex::{FieldId, Insn, MethodId, access};

use super::at::Later;
use super::dexfile::{DexFile, FieldEntry};
use super::{Class, Field, Method, dotted, mflag};
use crate::hash;
use crate::object::Ref;
use crate::{Env, Thrown, Vm};

/// How code calls a method.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Call {
    Virtual,
    Super,
    Direct,
    Static,
    Interface,
}

impl Call {
    /// True if this kind of call can reach the method.
    fn fits(self, method: &Method) -> bool {
        match self {
            Call::Static => method.is_static(),
            Call::Direct | Call::Virtual | Call::Super => !method.is_static(),
            Call::Interface => {
                !method.is_static()
                    && (method.class().is_interface() || method.class().superclass().is_none())
            }
        }
    }
}

impl Env {
    /// The class of a type index in code of `from`.
    pub(crate) fn resolve_type(&self, from: &'static Class, index: u32) -> Result<&'static Class, Thrown> {
        let file = file_of(from);
        if let Some(c) = file.known_type(index) {
            return Ok(c);
        }
        let name = match file.dex.type_name(index) {
            Ok(n) => n.as_bytes(),
            Err(e) => return Err(self.throw("java/lang/VerifyError", &e.to_string())),
        };
        let class = match name {
            [letter] => self.vm().primitive(*letter),
            _ => self.load(from.loader(), name)?,
        };
        let Some(class) = class else {
            return Err(self.no_class(name, Some(from)));
        };
        let element = innermost(class);
        if !element.is_primitive() && !from.may_touch(element) {
            let text =
                format!("Illegal class access: '{}' attempting to access '{}'", from.name(), class.name());
            return Err(self.throw("java/lang/IllegalAccessError", &text));
        }
        if let Some(slot) = file.tables().ty(index) {
            slot.set(class);
        }
        Ok(class)
    }

    pub(crate) fn no_class(&self, descriptor: &[u8], _from: Option<&Class>) -> Thrown {
        let name = dotted(descriptor).replace('.', "/");
        self.throw("java/lang/NoClassDefFoundError", &format!("Failed resolution of: L{name};"))
    }

    pub(crate) fn resolve_string(&self, file: &'static DexFile, index: u32) -> Result<Ref, Thrown> {
        let Some(slot) = file.tables().string(index) else {
            return Err(self.throw("java/lang/VerifyError", "string index out of range"));
        };
        let known = slot.load(Acquire);
        if known != 0 {
            return Ok(Ref::from_offset(known));
        }
        let text = match file.dex.string(index) {
            Ok(t) => t,
            Err(e) => return Err(self.throw("java/lang/VerifyError", &e.to_string())),
        };
        let string = self.intern_literal(text.as_bytes())?;
        slot.store(string.offset(), Release);
        Ok(string)
    }

    /// The field of an index, whatever kind it has.
    pub(crate) fn lookup_field(&self, from: &'static Class, index: u32) -> Result<&'static Field, Thrown> {
        let file = file_of(from);
        let entry = file.tables().field(index);
        if let Some(f) = entry.and_then(FieldEntry::field) {
            return Ok(f);
        }
        let bad = |e: bareapk_dex::Error| self.throw("java/lang/VerifyError", &e.to_string());
        let id = file.dex.field(index).map_err(bad)?;
        let class = self.resolve_type(from, id.class)?;
        let Some(field) = find_field(file, index, &id, class) else {
            let name = file.dex.string(id.name).map_err(bad)?;
            let ty = file.dex.type_name(id.ty).map_err(bad)?;
            let text = format!(
                "No field {name} of type {ty} in class {} or its superclasses (declaration of '{}' appears in {})",
                dotted_slashes(class),
                class.name(),
                class.file().map_or("the runtime", |d| &d.location)
            );
            return Err(self.throw("java/lang/NoSuchFieldError", &text));
        };
        if !from.may_use(field.class(), field.access_flags()) {
            let text = format!("Field '{field:?}' is inaccessible to class '{}'", from.name());
            return Err(self.throw("java/lang/IllegalAccessError", &text));
        }
        if let Some(entry) = entry {
            entry.set_field(field);
        }
        Ok(field)
    }

    /// The field for an instruction. Plain fields also get their entry in the fast tables.
    pub(crate) fn resolve_field(
        &self,
        from: &'static Class,
        index: u32,
        want_static: bool,
        write: bool,
    ) -> Result<&'static Field, Thrown> {
        let field = self.lookup_field(from, index)?;
        if field.is_static() != want_static {
            let (want, is) = if want_static { ("static", "instance") } else { ("instance", "static") };
            let text = format!("Expected '{field:?}' to be a {want} field rather than a {is} field");
            return Err(self.throw("java/lang/IncompatibleClassChangeError", &text));
        }
        let is_final = field.is_final();
        if write && is_final && !std::ptr::eq(field.class(), from) {
            let text =
                format!("Final field '{field:?}' cannot be written to by method of class '{}'", from.name());
            return Err(self.throw("java/lang/IllegalAccessError", &text));
        }
        if want_static {
            self.initialize(field.class_static())?;
        }
        // A final field of another class must keep coming here when it is written.
        let plain = !field.is_volatile() && !(is_final && !std::ptr::eq(field.class(), from));
        if plain && let Some(entry) = file_of(from).tables().field(index) {
            if !want_static {
                entry.set_place(field.offset);
            } else if field.class().is_initialized() {
                entry.set_place(field.class().object().offset() + field.offset);
            }
        }
        Ok(field)
    }

    /// The method of an index in code of `from`. Does not look at the object of the call.
    pub(crate) fn resolve_method(
        &self,
        from: &'static Class,
        index: u32,
        call: Call,
    ) -> Result<&'static Method, Thrown> {
        let file = file_of(from);
        let slot = file.tables().method(index);
        let known = slot.and_then(Later::get);
        let method = match known {
            Some(m) => m,
            None => self.lookup_method(from, file, index, call)?,
        };
        if !call.fits(method) {
            let is = match () {
                () if method.is_static() => "static",
                () if method.class().is_interface() => "interface",
                () if method.is_virtual() => "virtual",
                () => "direct",
            };
            let want = format!("{call:?}").to_lowercase();
            let text = format!(
                "The method '{}' was expected to be of type {want} but instead was found to be of type {is}",
                method.full_name()
            );
            return Err(self.throw("java/lang/IncompatibleClassChangeError", &text));
        }
        if known.is_none()
            && let Some(slot) = slot
        {
            slot.set(method);
        }
        Ok(method)
    }

    fn lookup_method(
        &self,
        from: &'static Class,
        file: &'static DexFile,
        index: u32,
        call: Call,
    ) -> Result<&'static Method, Thrown> {
        let bad = |e: bareapk_dex::Error| self.throw("java/lang/VerifyError", &e.to_string());
        let id = file.dex.method(index).map_err(bad)?;
        let class = self.vm().owner_of_methods(self.resolve_type(from, id.class)?);
        let name = file.dex.string(id.name).map_err(bad)?;
        let Some(method) = self.vm().find_method(file, &id, class) else {
            let kind = format!("{call:?}").to_lowercase();
            let text = format!(
                "No {kind} method {name}{} in class {} or its super classes (declaration of '{}' appears in {})",
                file.dex.proto_name(id.proto).unwrap_or_default(),
                dotted_slashes(class),
                class.name(),
                class.file().map_or("the runtime", |d| &d.location)
            );
            return Err(self.throw("java/lang/NoSuchMethodError", &text));
        };
        if !may_call(from, method) {
            let text = format!("Method '{}' is inaccessible to class '{}'", method.full_name(), from.name());
            return Err(self.throw("java/lang/IllegalAccessError", &text));
        }
        Ok(method)
    }

    /// The method that `super.name()` in code of `from` reaches.
    pub(crate) fn select_super(
        &self,
        from: &'static Class,
        method: &'static Method,
    ) -> Result<&'static Method, Thrown> {
        if !method.is_virtual() {
            return Ok(method);
        }
        if method.class().is_interface() && method.access & mflag::COPIED == 0 {
            // `Interface.super.name()` names the interface itself.
            return Ok(method);
        }
        let slot = method.vindex.load(Relaxed);
        match from.parent().filter(|s| slot < s.vtable_len) {
            Some(s) => Ok(s.vtable_method(slot)),
            None => Err(self.throw("java/lang/NoSuchMethodError", &method.full_name())),
        }
    }
}

/// The same for code that has not run yet. Nothing here loads a class, runs Java code or throws. What needs one of these stays
/// without an answer.
impl Vm {
    /// Finds what the code of a method names, as far as its class loader knows the classes already. Machine code is often made
    /// before all of a method has run, and for an index without an answer it asks the runtime each time.
    pub fn look_ahead(&self, method: &'static Method) {
        let (Some(code), from) = (method.code(), method.class_static()) else { return };
        let mut pc = 0;
        while let Ok(i) = Insn::decode(code.insns, pc) {
            pc += i.units();
            // Without an answer the runtime looks when the code gets there.
            let _ = match i.code {
                0x1c | 0x1f | 0x20 | 0x22..=0x25 => self.linked_type(from, i.index).map(|_| ()),
                0x52..=0x6d => self.link_field(from, i.index),
                0x6e | 0x74 => self.link_method(from, i.index, Call::Virtual),
                0x6f | 0x75 => self.link_method(from, i.index, Call::Super),
                0x70 | 0x76 => self.link_method(from, i.index, Call::Direct),
                0x71 | 0x77 => self.link_method(from, i.index, Call::Static),
                0x72 | 0x78 => self.link_method(from, i.index, Call::Interface),
                _ => None,
            };
        }
    }

    fn linked_type(&self, from: &'static Class, index: u32) -> Option<&'static Class> {
        let file = from.file()?;
        if let Some(c) = file.known_type(index) {
            return Some(c);
        }
        let class = match file.dex.type_name(index).ok()?.as_bytes() {
            [letter] => self.primitive(*letter)?,
            name => from.loader().known(name)?,
        };
        let element = innermost(class);
        let is_open = element.is_primitive() || from.may_touch(element);
        is_open.then(|| file.tables().ty(index).map(|slot| slot.set(class)))?
    }

    fn link_field(&self, from: &'static Class, index: u32) -> Option<()> {
        let file = from.file()?;
        let entry = file.tables().field(index).filter(|e| e.field().is_none())?;
        let id = file.dex.field(index).ok()?;
        let field = find_field(file, index, &id, self.linked_type(from, id.class)?)?;
        from.may_use(field.class(), field.access_flags()).then(|| entry.set_field(field))
    }

    fn link_method(&self, from: &'static Class, index: u32, call: Call) -> Option<()> {
        let file = from.file()?;
        let slot = file.tables().method(index).filter(|s| s.get().is_none())?;
        let id = file.dex.method(index).ok()?;
        let class = self.owner_of_methods(self.linked_type(from, id.class)?);
        let method = self.find_method(file, &id, class)?;
        (call.fits(method) && may_call(from, method)).then(|| _ = slot.set(method))
    }

    /// Arrays have the methods of `Object`.
    fn owner_of_methods(&self, class: &'static Class) -> &'static Class {
        if class.is_array() || class.is_primitive() { self.known().object } else { class }
    }

    /// The method of a class, or of those above it, that an entry of a file names.
    fn find_method(
        &self,
        file: &'static DexFile,
        id: &MethodId,
        class: &'static Class,
    ) -> Option<&'static Method> {
        let name = file.dex.string(id.name).ok()?;
        let hash = hash::method(name.as_bytes(), proto_hash(file, id.proto));
        let same = |m: &Method| {
            if let Some(d) = m.class().file()
                && std::ptr::eq(d, file)
            {
                return d.dex.method(m.index).is_ok_and(|x| x.name == id.name && x.proto == id.proto);
            }
            m.name_bytes() == name.as_bytes()
                && file.dex.proto_name(id.proto).is_ok_and(|p| p == m.descriptor())
        };
        let of_object = || {
            let found = self.known().object.find_like(hash, same);
            found.filter(|m| class.is_interface() && m.access & access::PUBLIC != 0)
        };
        class.find_like(hash, same).or_else(of_object)
    }
}

/// The field that the class itself declares, by its index in their file. This reads no names. Fields of each kind have the
/// order of the file.
fn own_field(file: &'static DexFile, index: u32, class: &'static Class) -> Option<&'static Field> {
    class.file().filter(|f| std::ptr::eq(*f, file))?;
    let (of_class, of_objects) = class.fields().split_at(class.static_count as usize);
    let find = |fields: &'static [Field]| fields.binary_search_by_key(&index, |f| f.index).ok().map(|n| &fields[n]);
    find(of_class).or_else(|| find(of_objects))
}

fn find_field(file: &'static DexFile, index: u32, id: &FieldId, class: &'static Class) -> Option<&'static Field> {
    if let Some(field) = own_field(file, index, class) {
        return Some(field);
    }
    let (name, ty) = (file.dex.string(id.name).ok()?, file.dex.type_name(id.ty).ok()?);
    class.find_field_by(&|f| {
        if let Some(d) = f.class().file()
            && std::ptr::eq(d, file)
        {
            return d.dex.field(f.index).is_ok_and(|x| x.name == id.name && x.ty == id.ty);
        }
        f.descriptor() == ty.as_bytes() && *f.name() == *name.to_str()
    })
}

/// The rules of access, with the exception that everybody can copy an array.
fn may_call(from: &Class, method: &Method) -> bool {
    let copies_array = method.class().superclass().is_none() && method.name() == "clone";
    copies_array || from.may_use(method.class(), method.access)
}

pub(crate) fn innermost(mut class: &'static Class) -> &'static Class {
    while let Some(c) = class.element() {
        class = c;
    }
    class
}

fn dotted_slashes(class: &Class) -> String {
    super::mutf8_str(class.desc()).into_owned()
}

fn file_of(class: &'static Class) -> &'static DexFile {
    class.file().expect("only code from a DEX file has indexes")
}

/// The hash of a prototype's descriptor, remembered for each file.
pub(crate) fn proto_hash(file: &DexFile, index: u32) -> u32 {
    let slot = file.tables().proto(index);
    if let Some(known) = slot.map(|s| s.load(Relaxed)).filter(|h| *h != 0) {
        return known;
    }
    let mut h = hash::add(hash::START, b"(");
    if let Ok(proto) = file.dex.proto(index) {
        for p in proto.params.iter() {
            h = hash::add(h, file.dex.type_name(p).map_or(b"?", |n| n.as_bytes()));
        }
        h = hash::add(h, b")");
        h = hash::add(h, file.dex.type_name(proto.return_type).map_or(b"?", |n| n.as_bytes()));
    }
    if let Some(s) = slot {
        s.store(h, Relaxed);
    }
    h
}
