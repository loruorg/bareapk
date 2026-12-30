//! What the indexes in code stand for. Each answer is stored in the tables of the DEX file.

use std::sync::atomic::Ordering::*;

use bareapk_dex::access;

use super::dexfile::DexFile;
use super::{Class, Field, Method, dotted, mflag};
use crate::hash;
use crate::object::Ref;
use crate::{Env, Thrown};

/// How code calls a method.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Call {
    Virtual,
    Super,
    Direct,
    Static,
    Interface,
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
        if let Some(slot) = file.type_slot(index) {
            slot.store(std::ptr::from_ref(class).cast_mut(), Release);
        }
        Ok(class)
    }

    pub(crate) fn no_class(&self, descriptor: &[u8], _from: Option<&Class>) -> Thrown {
        let name = dotted(descriptor).replace('.', "/");
        self.throw("java/lang/NoClassDefFoundError", &format!("Failed resolution of: L{name};"))
    }

    pub(crate) fn resolve_string(&self, file: &'static DexFile, index: u32) -> Result<Ref, Thrown> {
        let Some(slot) = file.string_slot(index) else {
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
        // SAFETY: only fields of the runtime are stored, and they live as long as it.
        if let Some(f) = unsafe { file.tables().fields[index as usize & 0xffff].load(Acquire).as_ref() } {
            return Ok(f);
        }
        let bad = |e: bareapk_dex::Error| self.throw("java/lang/VerifyError", &e.to_string());
        let id = file.dex.field(index).map_err(bad)?;
        let class = self.resolve_type(from, id.class)?;
        let name = file.dex.string(id.name).map_err(bad)?;
        let ty = file.dex.type_name(id.ty).map_err(bad)?;
        let same = |f: &Field| {
            if let Some(d) = f.class().file()
                && std::ptr::eq(d, file)
            {
                return d.dex.field(f.index).is_ok_and(|x| x.name == id.name && x.ty == id.ty);
            }
            f.descriptor() == ty.as_bytes() && *f.name() == *name.to_str()
        };
        let Some(field) = class.find_field_by(&same) else {
            let text = format!(
                "No field {name} of type {ty} in class {} or its superclasses (declaration of '{}' appears in {})",
                dotted_slashes(class),
                class.name(),
                class.file().map_or("the runtime", |d| &d.location)
            );
            return Err(self.throw("java/lang/NoSuchFieldError", &text));
        };
        if !from.may_use(field.class(), field.access) {
            let text = format!("Field '{field:?}' is inaccessible to class '{}'", from.name());
            return Err(self.throw("java/lang/IllegalAccessError", &text));
        }
        file.tables().fields[index as usize & 0xffff].store(std::ptr::from_ref(field).cast_mut(), Release);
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
        let is_final = field.access & access::FINAL != 0;
        if write && is_final && !std::ptr::eq(field.class(), from) {
            let text =
                format!("Final field '{field:?}' cannot be written to by method of class '{}'", from.name());
            return Err(self.throw("java/lang/IllegalAccessError", &text));
        }
        if want_static {
            self.initialize(field_class(field))?;
        }
        // A final field of another class must keep coming here when it is written.
        let plain = !field.is_volatile() && !(is_final && !std::ptr::eq(field.class(), from));
        if plain {
            let tables = file_of(from).tables();
            let i = index as usize & 0xffff;
            if !want_static {
                tables.instance[i].store(field.offset, Release);
            } else if field.class().is_initialized() {
                tables.statics[i].store(field.class().object().offset() + field.offset, Release);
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
        let slot = &file.tables().methods[index as usize & 0xffff];
        // SAFETY: only methods of the runtime are stored, and they live as long as it.
        let known = unsafe { slot.load(Acquire).as_ref() };
        let method = match known {
            Some(m) => m,
            None => self.lookup_method(from, file, index, call)?,
        };
        let fits = match call {
            Call::Static => method.is_static(),
            Call::Direct => !method.is_static(),
            Call::Virtual => !method.is_static(),
            Call::Super => !method.is_static(),
            Call::Interface => {
                !method.is_static()
                    && (method.class().is_interface() || method.class().superclass().is_none())
            }
        };
        if !fits {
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
        if known.is_none() {
            slot.store(std::ptr::from_ref(method).cast_mut(), Release);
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
        let mut class = self.resolve_type(from, id.class)?;
        let name = file.dex.string(id.name).map_err(bad)?;
        let hash = hash::method(name.as_bytes(), proto_hash(file, id.proto));
        if class.is_array() || class.is_primitive() {
            class = self.vm().known().object;
        }
        let same = |m: &Method| {
            if let Some(d) = m.class().file()
                && std::ptr::eq(d, file)
            {
                return d.dex.method(m.index).is_ok_and(|x| x.name == id.name && x.proto == id.proto);
            }
            m.name_bytes() == name.as_bytes()
                && file.dex.proto_name(id.proto).is_ok_and(|p| p == m.descriptor())
        };
        let mut found = class.find_like(hash, same);
        if found.is_none() && class.is_interface() {
            found = self.vm().known().object.find_like(hash, same).filter(|m| m.access & access::PUBLIC != 0);
        }
        let Some(method) = found else {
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
        let array_clone = method.class().superclass().is_none() && name == "clone";
        if !array_clone && !from.may_use(method.class(), method.access) {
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

pub(crate) fn innermost(mut class: &'static Class) -> &'static Class {
    while let Some(c) = class.element() {
        class = c;
    }
    class
}

pub(crate) fn field_class(field: &'static Field) -> &'static Class {
    // SAFETY: the linker stores the class before anybody can get the field.
    unsafe { &*field.class.load(Relaxed) }
}

fn dotted_slashes(class: &Class) -> String {
    super::mutf8_str(class.desc()).into_owned()
}

fn file_of(class: &'static Class) -> &'static DexFile {
    class.file().expect("only code from a DEX file has indexes")
}

/// The hash of a prototype's descriptor, remembered for each file.
pub(crate) fn proto_hash(file: &DexFile, index: u32) -> u32 {
    let slot = file.tables().protos.get(index as usize);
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
