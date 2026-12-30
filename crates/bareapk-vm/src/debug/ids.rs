//! Numbers for objects, classes, methods and fields that a debugger can name.

use std::collections::HashMap;

use super::wire::{Fault, Out, Result};
use crate::class::{Class, Field, Method, at, flag};
use crate::object::{Ref, Value};
use crate::{Env, Global, Weak};

/// Added to the numbers of classes, so that no object has the same one.
const TYPE: u64 = 1 << 40;

/// The objects that the debugger knows. A number stays with its object and does not keep it alive.
#[derive(Default)]
pub(super) struct Ids {
    last: u64,
    known: HashMap<u64, Known>,
    /// The numbers by the places of the objects. Another object can have a place later.
    places: HashMap<u32, u64>,
}

struct Known {
    object: Weak,
    /// The debugger wants the object to stay.
    kept: Option<Global>,
}

impl Ids {
    pub fn of(&mut self, env: &Env, object: Ref) -> u64 {
        if object.is_null() {
            return 0;
        }
        if let Some(id) = self.places.get(&object.offset())
            && self.known.get(id).is_some_and(|k| k.object.get(env) == Some(object))
        {
            return *id;
        }
        self.last += 1;
        self.known.insert(self.last, Known { object: env.weak(object), kept: None });
        self.places.insert(object.offset(), self.last);
        self.last
    }

    /// Null for zero.
    pub fn object(&self, env: &Env, id: u64) -> Result<Ref> {
        if id == 0 {
            return Ok(Ref::NULL);
        }
        self.known.get(&id).and_then(|k| k.object.get(env)).ok_or(Fault::InvalidObject)
    }

    /// True if the object of a number is gone.
    pub fn is_dead(&self, env: &Env, id: u64) -> Result<bool> {
        self.known.get(&id).map(|k| k.object.get(env).is_none()).ok_or(Fault::InvalidObject)
    }

    pub fn keep(&mut self, env: &Env, id: u64, keep: bool) {
        if let Some(k) = self.known.get_mut(&id) {
            k.kept = k.object.get(env).filter(|_| keep).map(|o| env.global(o));
        }
    }

    pub fn forget(&mut self, id: u64) {
        self.known.remove(&id);
        self.places.retain(|_, known| *known != id);
    }
}

pub(super) fn type_id(class: &Class) -> u64 {
    TYPE | u64::from(class.id)
}

/// The class of a number.
pub(super) fn class_of(env: &Env, id: u64) -> Result<&'static Class> {
    let number = id ^ TYPE;
    let classes = env.vm().classes();
    classes.iter().find(|c| u64::from(c.id) == number).copied().ok_or(Fault::InvalidClass)
}

pub(super) fn method_of(class: &'static Class, id: u64) -> Result<&'static Method> {
    class.methods().iter().find(|m| u64::from(m.id) == id).ok_or(Fault::InvalidMethodId)
}

/// The number of a field is its place, because some commands name a field without its class.
pub(super) fn field_id(field: &Field) -> u64 {
    at::offset_of(field).into()
}

/// The field with a number, in a class, in one above, or in an interface.
pub(super) fn field_of(class: &'static Class, id: u64) -> Result<&'static Field> {
    let above = std::iter::successors(Some(class), |c| c.parent());
    let all = above.flat_map(|c| [c].into_iter().chain(c.rows().iter().map(|row| row.interface())));
    all.flat_map(|c| c.fields()).find(|f| field_id(f) == id).ok_or(Fault::InvalidFieldId)
}

/// `TypeTag` of the protocol.
pub(super) fn type_tag(class: &Class) -> u8 {
    match class {
        c if c.is_array() => 3,
        c if c.is_interface() => 2,
        _ => 1,
    }
}

/// `ClassStatus` of the protocol: verified and prepared, and then initialized or an error.
pub(super) fn status(class: &Class) -> u32 {
    if class.is_array() || class.is_primitive() {
        return 0;
    }
    match class.status() {
        crate::class::Status::Initialized => 7,
        crate::class::Status::Failed => 8,
        _ => 3,
    }
}

pub(super) fn signature(class: &Class) -> String {
    String::from_utf8_lossy(class.descriptor()).into_owned()
}

/// `Tag` of the protocol for an object: some classes have one of their own.
pub(super) fn object_tag(env: &Env, object: Ref) -> u8 {
    if object.is_null() {
        return b'L';
    }
    let (class, known) = (env.class_of_static(object), env.vm().known());
    match class {
        c if c.is_array() => b'[',
        c if c.is_string() => b's',
        c if c.flags & flag::CLASS != 0 => b'c',
        c if c.is_subclass_of(known.thread) => b't',
        c if c.is_subclass_of(known.class_loader) => b'l',
        c if c.desc() == b"Ljava/lang/ThreadGroup;" => b'g',
        _ => b'L',
    }
}

/// Writes a value without its tag.
pub(super) fn write_plain(env: &Env, ids: &mut Ids, out: &mut Out, value: Value) {
    match value {
        Value::Void => {}
        Value::Boolean(v) => _ = out.flag(v),
        Value::Byte(v) => _ = out.u8(v as u8),
        Value::Char(v) => _ = out.u16(v),
        Value::Short(v) => _ = out.u16(v as u16),
        Value::Int(v) => _ = out.u32(v as u32),
        Value::Float(v) => _ = out.u32(v.to_bits()),
        Value::Long(v) => _ = out.u64(v as u64),
        Value::Double(v) => _ = out.u64(v.to_bits()),
        Value::Ref(v) => {
            let id = ids.of(env, v);
            out.u64(id);
        }
    }
}

pub(super) fn write_value(env: &Env, ids: &mut Ids, out: &mut Out, value: Value) {
    out.u8(match value {
        Value::Ref(v) => object_tag(env, v),
        other => other.letter(),
    });
    write_plain(env, ids, out, value);
}
