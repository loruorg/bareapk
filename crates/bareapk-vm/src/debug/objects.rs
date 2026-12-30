//! Commands about objects, strings, arrays and class loaders.

use std::sync::Arc;

use super::ids::{self, class_of, field_of, method_of, type_id, type_tag};
use super::invoke;
use super::step::thread_number;
use super::types::{read_plain, write_field};
use super::wire::{Fault, In, Out, Result};
use super::{Answer, Session};
use crate::class::{Class, flag};
use crate::object::{ARRAY_LENGTH, Ref, Value, array_data, shift_of};
use crate::{Env, Vm};

impl Session {
    fn object(&self, env: &Env, data: &mut In) -> Result<Ref> {
        let id = data.u64()?;
        self.ids().object(env, id)?.non_null().ok_or(Fault::InvalidObject)
    }

    pub(super) fn objects(
        self: &Arc<Self>,
        env: &Env,
        set: u8,
        number: u8,
        packet: u32,
        data: &mut In,
    ) -> Result<Answer> {
        let mut out = Out::default();
        // These work with objects that are gone.
        if set == 9 && matches!(number, 7..=9) {
            let id = data.u64()?;
            match number {
                9 => _ = out.flag(self.ids().is_dead(env, id)?),
                _ => self.ids().keep(env, id, number == 7),
            }
            return Ok(Answer::Now(out));
        }
        let object = self.object(env, data)?;
        let class = env.class_of_static(object);
        match (set, number) {
            // ObjectReference: ReferenceType, GetValues, SetValues
            (9, 1) => _ = out.u8(type_tag(class)).u64(type_id(class)),
            (9, 2) => {
                let count = data.count()?;
                out.count(count);
                for _ in 0..count {
                    let field = field_of(class, data.u64()?)?;
                    let holder = if field.is_static() { field.class_static().object() } else { object };
                    let value =
                        env.load_value(holder, field.offset, field.letter(), crate::api::order(field));
                    env.put_value(self, &mut out, value);
                }
            }
            (9, 3) => {
                for _ in 0..data.count()? {
                    let field = field_of(class, data.u64()?)?;
                    let value = read_plain(self, env, data, field.letter())?;
                    let holder = if field.is_static() { field.class_static().object() } else { object };
                    write_field(env, holder, field, value)?;
                }
            }
            // InvokeMethod
            (9, 6) => {
                let thread = thread_number(env, self, data.u64()?)?;
                let declares = class_of(env, data.u64()?)?;
                let method = method_of(declares, data.u64()?)?;
                if !class.is_subclass_of(declares) || method.is_constructor() {
                    return Err(Fault::InvalidMethodId);
                }
                let this = if method.is_static() { None } else { Some(object) };
                let work = self.read_invoke(env, packet, declares, method, this, data)?;
                invoke::start(env, thread, work)?;
                return Ok(Answer::Later);
            }
            // ReferringObjects
            (9, 10) => {
                let most = data.u32()? as usize;
                let found = env.referring(object, most);
                out.list(found, |out, o| env.put_value(self, out, Value::Ref(o)));
            }
            // StringReference.Value
            (10, 1) => {
                if !class.is_string() {
                    return Err(Fault::InvalidString);
                }
                out.text(&env.text(object).to_string());
            }
            // ArrayReference: Length, GetValues, SetValues
            (13, _) => self.array(env, object, class, number, data, &mut out)?,
            // ClassLoaderReference.VisibleClasses
            (14, 1) => {
                let loader = env.loader_of_object(object).map_err(|t| {
                    env.catch(t);
                    Fault::InvalidObject
                })?;
                let all: Vec<&Class> = env.vm().classes().iter().copied().collect();
                let seen = all.into_iter().filter(|c| loader.known(c.descriptor()).is_some_and(|k| k == *c));
                out.list(seen, |out, c| _ = out.u8(type_tag(c)).u64(type_id(c)));
            }
            // ClassObjectReference.ReflectedType
            (17, 1) => {
                if ids::object_tag(env, object) != b'c' {
                    return Err(Fault::InvalidObject);
                }
                let class = env.class_static(object);
                out.u8(type_tag(class)).u64(type_id(class));
            }
            _ => return Err(Fault::NotImplemented),
        }
        Ok(Answer::Now(out))
    }

    fn array(
        &self,
        env: &Env,
        array: Ref,
        class: &'static Class,
        number: u8,
        data: &mut In,
        out: &mut Out,
    ) -> Result<()> {
        if !class.is_array() {
            return Err(Fault::InvalidArray);
        }
        let len = env.load_at::<i32>(array, ARRAY_LENGTH, std::sync::atomic::Ordering::Relaxed) as u32;
        if number == 1 {
            out.u32(len);
            return Ok(());
        }
        let (first, count, letter) = (data.u32()?, data.u32()?, class.letter);
        if first.checked_add(count).is_none_or(|end| end > len) {
            return Err(Fault::InvalidLength);
        }
        let shift = shift_of(letter);
        let place = |i: u32| array_data(shift) + ((first + i) << shift);
        let order = std::sync::atomic::Ordering::Relaxed;
        match number {
            2 => {
                let is_plain = letter != b'L';
                let tag = match class.component().map(|c| (c.is_array(), c.is_string())) {
                    _ if is_plain => letter,
                    Some((true, _)) => b'[',
                    Some((_, true)) => b's',
                    _ => b'L',
                };
                out.u8(tag).u32(count);
                for i in 0..count {
                    let value = env.load_value(array, place(i), letter, order);
                    if is_plain {
                        ids::write_plain(env, &mut self.ids(), out, value);
                    } else {
                        env.put_value(self, out, value);
                    }
                }
            }
            3 => {
                let element = class.element().ok_or(Fault::InvalidArray)?;
                for i in 0..count {
                    let value = read_plain(self, env, data, letter)?;
                    if let Value::Ref(v) = value
                        && !v.is_null()
                        && !env.class_of_static(v).is_subclass_of(element)
                    {
                        return Err(Fault::TypeMismatch);
                    }
                    env.store_value(array, place(i), value, order);
                }
            }
            _ => return Err(Fault::NotImplemented),
        }
        Ok(())
    }
}

/// True if an object has another one in a field or an element.
fn has_reference(vm: &Vm, o: u32, to: u32) -> bool {
    let class = vm.class_at(o);
    let is_in = |start: u32, count: u32| (0..count).any(|i| vm.word(o + start + i * 4) == to);
    if class.is_array() {
        return class.letter == b'L' && is_in(array_data(2), vm.word(o + ARRAY_LENGTH));
    }
    let statics = class.flags & flag::CLASS != 0 && {
        let (start, count) = vm.class_of_mirror(o).static_refs;
        is_in(start, count)
    };
    statics || class.ref_fields().iter().any(|(start, count)| is_in(*start, *count))
}

impl Env {
    /// Objects with a reference to an object, up to a number of them. Zero stands for all.
    fn referring(&self, to: Ref, most: usize) -> Vec<Ref> {
        let vm = self.vm();
        let mut found = Vec::new();
        self.with_all_stopped(|_| {
            vm.heap().each_object(|o| {
                if (most == 0 || found.len() < most) && has_reference(vm, o, to.offset()) {
                    found.push(Ref::from_offset(o));
                }
            });
        });
        found
    }
}
