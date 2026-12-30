//! Answers the questions of code before it runs: the places of its methods, and what its indexes stand for. Then a session
//! that uses the image does not write to the pages with methods and tables.

use std::sync::atomic::Ordering::*;

use bareapk_dex::{IndexKind, Insn, Payload};

use crate::class::resolve::Call;
use crate::class::{Class, Kind, Method, mflag};
use crate::object::Ref;
use crate::{Env, Thrown};

impl Env {
    /// Does it for all classes that are linked now. It links no class and starts none.
    pub(crate) fn settle_classes(&self) {
        let classes = self.vm().classes().clone();
        for class in &classes {
            // Subclasses look for methods by their hashes.
            class.slots_with(0).for_each(drop);
            for m in class.methods() {
                self.settle_method(m);
            }
            for slot in 0..class.vtable_len {
                let m = class.vtable_method(slot);
                if m.access & mflag::COPIED != 0 {
                    self.settle_method(m);
                }
            }
        }
        for class in &classes {
            for m in class.methods().iter().filter(|m| m.kind() == Kind::Bytecode as u8) {
                self.settle_code(class, m);
            }
        }
    }

    /// Asks for what objects remember after the first question: the names of classes and the hashes of strings. Else the first
    /// question in a session would write to a page of the image.
    pub(crate) fn settle_objects(&self) {
        let classes = self.vm().classes().clone();
        for class in &classes {
            self.forget(self.call::<Ref>(class.object(), "getName", "()Ljava/lang/String;", ()));
        }
        let mut strings = Vec::new();
        self.vm().heap().each_object(|o| {
            if self.vm().class_at(o).is_string() {
                strings.push(o);
            }
        });
        for s in strings {
            self.string_hash(Ref::from_offset(s));
        }
    }

    pub(super) fn settle_method(&self, m: &'static Method) {
        if m.kind() != Kind::Slow as u8 || m.access & mflag::CONFLICT != 0 {
            return;
        }
        if let Some(code) = m.native() {
            // A wrong type is reported at the first call.
            if code.check(m).is_ok() {
                m.kind.store(Kind::Native as u8, Release);
            }
        } else if m.code_off != 0 && !m.is_native() {
            self.forget(self.prepare(m));
        }
    }

    /// An error here comes again when a session runs the code.
    fn forget<T>(&self, result: Result<T, Thrown>) {
        if let Err(thrown) = result {
            self.catch(thrown);
        }
    }

    fn settle_code(&self, class: &'static Class, m: &'static Method) {
        let (Some(file), Some(code)) = (class.file(), m.code()) else { return };
        let mut pc = 0;
        while pc < code.insns.len() {
            if matches!(code.insns[pc], 0x0100 | 0x0200 | 0x0300) {
                match Payload::decode(code.insns, pc) {
                    Ok(data) => pc += data.units(),
                    Err(_) => return,
                }
                continue;
            }
            let Ok(insn) = Insn::decode(code.insns, pc) else { return };
            pc += insn.units();
            match insn.op.index {
                IndexKind::String => self.forget(self.resolve_string(file, insn.index)),
                IndexKind::Type => {
                    self.known_type(class, insn.index);
                }
                IndexKind::Field => self.settle_field(class, insn.index, matches!(insn.code, 0x60..=0x6d)),
                IndexKind::Method => self.settle_call(class, insn.index, insn.code),
                _ => {}
            }
        }
    }

    /// The class of an index, if it is linked.
    fn known_type(&self, from: &'static Class, index: u32) -> Option<&'static Class> {
        let file = from.file()?;
        if let Some(class) = file.known_type(index) {
            return Some(class);
        }
        let name = file.dex.type_name(index).ok()?.as_bytes();
        if name.len() > 1 && from.loader().known(name).is_none() {
            return None;
        }
        self.resolve_type(from, index).map_err(|t| self.catch(t)).ok()
    }

    fn settle_field(&self, from: &'static Class, index: u32, is_static: bool) {
        let Some(id) = from.file().and_then(|f| f.dex.field(index).ok()) else { return };
        if self.known_type(from, id.class).is_none() {
            return;
        }
        match self.lookup_field(from, index) {
            // The place of a static field counts when its class has started.
            Ok(f) if f.is_static() == is_static && (!is_static || f.class().is_initialized()) => {
                self.forget(self.resolve_field(from, index, is_static, false));
            }
            Ok(_) => {}
            Err(t) => _ = self.catch(t),
        }
    }

    fn settle_call(&self, from: &'static Class, index: u32, code: u8) {
        let Some(id) = from.file().and_then(|f| f.dex.method(index).ok()) else { return };
        if self.known_type(from, id.class).is_none() {
            return;
        }
        let call = match code {
            0x6e | 0x74 => Call::Virtual,
            0x6f | 0x75 => Call::Super,
            0x70 | 0x76 => Call::Direct,
            0x71 | 0x77 => Call::Static,
            0x72 | 0x78 => Call::Interface,
            _ => return,
        };
        self.forget(self.resolve_method(from, index, call));
    }
}
