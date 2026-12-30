//! Commands about classes, their methods and fields.

use super::ids::{class_of, field_id, field_of, method_of, signature, status, type_id, type_tag};
use super::invoke::{self, Argument, Invoke};
use super::step::thread_number;
use super::wire::{Fault, In, Out, Result};
use super::{Answer, Session};
use crate::Env;
use crate::class::{Class, Field, Method};
use crate::object::{Ref, Value};

/// The start of each source line in the code of a method, in the order of the code.
pub(super) fn lines(method: &Method) -> Vec<(u32, u32)> {
    let read = || {
        let info = method.class().dex()?.debug_info(method.code()?.debug_info_off).ok()??;
        Some(info.positions().ok()?.into_iter().map(|p| (p.address, p.line)).collect::<Vec<_>>())
    };
    let mut rows = read().unwrap_or_default();
    rows.sort_by_key(|r| r.0);
    rows
}

/// A local variable or a parameter.
struct Variable {
    start: u32,
    end: u32,
    name: String,
    descriptor: String,
    generic: String,
    register: u32,
}

/// Debuggers expect the arguments in front, and here they are in the last registers.
fn slot_of(method: &Method, register: u32, registers: u32) -> u32 {
    let (ins, locals) = (u32::from(method.ins), registers - u32::from(method.ins));
    if register < locals { register + ins } else { register - locals }
}

/// The opposite.
pub(super) fn register_of(method: &Method, slot: u32) -> Result<u32> {
    let registers = u32::from(method.code().ok_or(Fault::AbsentInformation)?.registers);
    let (ins, locals) = (u32::from(method.ins), registers - u32::from(method.ins));
    let register = if slot < ins { slot + locals } else { slot - ins };
    if slot < registers { Ok(register) } else { Err(Fault::InvalidSlot) }
}

fn variables(method: &Method) -> Option<Vec<Variable>> {
    let (dex, code) = (method.class().dex()?, method.code()?);
    let info = dex.debug_info(code.debug_info_off).ok()??;
    let text = |i: Option<u32>| i.and_then(|i| dex.string(i).ok()).map(|s| s.to_string());
    let locals = info.locals().ok()?;
    let mut all: Vec<Variable> = Vec::new();
    // A parameter is there from the start until something else gets its register.
    let end_of = |register: u32| {
        locals.iter().filter(|l| l.register == register).map(|l| l.start).min().unwrap_or(u32::MAX)
    };
    let mut register = u32::from(code.registers - code.ins);
    if !method.is_static() {
        all.push(Variable {
            start: 0,
            end: end_of(register),
            name: "this".into(),
            descriptor: signature(method.class()),
            generic: String::new(),
            register,
        });
        register += 1;
    }
    let names = info.parameter_names().ok()?;
    for (descriptor, name) in method.types().0.into_iter().zip(names) {
        if let Some(name) = text(name) {
            let descriptor = String::from_utf8_lossy(descriptor).into_owned();
            all.push(Variable {
                start: 0,
                end: end_of(register),
                name,
                descriptor,
                generic: String::new(),
                register,
            });
        }
        register += if matches!(descriptor, b"J" | b"D") { 2 } else { 1 };
    }
    for l in locals {
        let descriptor = l.ty.and_then(|t| dex.type_name(t).ok()).map(|s| s.to_string());
        if let (Some(name), Some(descriptor)) = (text(l.name), descriptor) {
            let generic = text(l.signature).unwrap_or_default();
            all.push(Variable {
                start: l.start,
                end: l.end,
                name,
                descriptor,
                generic,
                register: l.register,
            });
        }
    }
    Some(all)
}

/// A value of a type that both sides know.
pub(super) fn read_plain(session: &Session, env: &Env, data: &mut In, letter: u8) -> Result<Value> {
    Ok(match letter {
        b'Z' => Value::Boolean(data.flag()?),
        b'B' => Value::Byte(data.u8()? as i8),
        b'C' => Value::Char(data.u16()?),
        b'S' => Value::Short(data.u16()? as i16),
        b'I' => Value::Int(data.u32()? as i32),
        b'F' => Value::Float(f32::from_bits(data.u32()?)),
        b'J' => Value::Long(data.u64()? as i64),
        b'D' => Value::Double(f64::from_bits(data.u64()?)),
        b'V' => Value::Void,
        _ => {
            let id = data.u64()?;
            Value::Ref(session.ids().object(env, id)?)
        }
    })
}

/// A value with its tag.
pub(super) fn read_value(session: &Session, env: &Env, data: &mut In) -> Result<Value> {
    let tag = data.u8()?;
    read_plain(session, env, data, tag)
}

/// Stores a value from the debugger, if the field can have it.
pub(super) fn write_field(env: &Env, object: Ref, field: &'static Field, value: Value) -> Result<()> {
    if value.letter() != field.letter() {
        return Err(Fault::TypeMismatch);
    }
    if let Value::Ref(v) = value
        && !v.is_null()
    {
        let class = env.ask_java(|| env.type_class(field.class_static(), field.descriptor()))?;
        if !env.class_of_static(v).is_subclass_of(class) {
            return Err(Fault::TypeMismatch);
        }
    }
    env.store_value(object, field.offset, value, crate::api::store_order(field));
    Ok(())
}

impl Session {
    pub(super) fn types(
        self: &std::sync::Arc<Self>,
        env: &Env,
        set: u8,
        number: u8,
        packet: u32,
        data: &mut In,
    ) -> Result<Answer> {
        let class = class_of(env, data.u64()?)?;
        let mut out = Out::default();
        match (set, number) {
            (2, _) => self.type_command(env, class, number, data, &mut out)?,
            // ClassType: Superclass, SetValues, InvokeMethod, NewInstance, and InterfaceType.InvokeMethod
            (3, 1) => _ = out.u64(class.parent().map_or(0, type_id)),
            (3, 2) => {
                for _ in 0..data.count()? {
                    let field = field_of(class, data.u64()?)?;
                    let value = read_plain(self, env, data, field.letter())?;
                    if !field.is_static() {
                        return Err(Fault::InvalidFieldId);
                    }
                    write_field(env, class.object(), field, value)?;
                }
            }
            (3, 3 | 4) | (5, 1) => {
                let thread = thread_number(env, self, data.u64()?)?;
                let method = method_of(class, data.u64()?)?;
                let is_new = (set, number) == (3, 4);
                if is_new != method.is_constructor() || !is_new && !method.is_static() {
                    return Err(Fault::InvalidMethodId);
                }
                let work = self.read_invoke(env, packet, class, method, None, data)?;
                invoke::start(env, thread, Invoke { is_new, ..work })?;
                return Ok(Answer::Later);
            }
            // ArrayType.NewInstance
            (4, 1) => {
                let length = data.u32()? as i32;
                if !class.is_array() {
                    return Err(Fault::InvalidArray);
                }
                let array = env.ask_java(|| env.alloc_array(class, length))?;
                let mut ids = self.ids();
                let id = ids.of(env, array);
                ids.keep(env, id, true);
                out.u8(b'[').u64(id);
            }
            (6, _) => method_command(method_of(class, data.u64()?)?, number, &mut out)?,
            _ => return Err(Fault::NotImplemented),
        }
        Ok(Answer::Now(out))
    }

    /// The arguments and options of a call. The caller sets what is special about it.
    pub(super) fn read_invoke(
        self: &std::sync::Arc<Self>,
        env: &Env,
        packet: u32,
        class: &'static Class,
        method: &'static Method,
        this: Option<Ref>,
        data: &mut In,
    ) -> Result<Invoke> {
        /// `InvokeOptions` of the protocol.
        const ALONE: u32 = 1;
        const EXACT: u32 = 2;
        let (letters, count) = (method.letters().get(1..).unwrap_or(&[]), data.count()?);
        if count != letters.len() {
            return Err(Fault::IllegalArgument);
        }
        let mut arguments = Vec::new();
        for (letter, descriptor) in letters.iter().zip(method.types().0) {
            let value = read_value(self, env, data)?;
            if value.letter() != *letter {
                return Err(Fault::TypeMismatch);
            }
            arguments.push(match value {
                Value::Ref(v) => {
                    let wanted = env.ask_java(|| env.type_class(method.class_static(), descriptor))?;
                    if !v.is_null() && !env.class_of_static(v).is_subclass_of(wanted) {
                        return Err(Fault::TypeMismatch);
                    }
                    Argument::Object(v.non_null().map(|v| env.global(v)))
                }
                other => Argument::Plain(other),
            });
        }
        let options = data.u32()?;
        Ok(Invoke {
            session: self.clone(),
            packet,
            class,
            method,
            this: this.map(|t| env.global(t)),
            arguments,
            is_new: false,
            is_exact: options & EXACT != 0,
            is_alone: options & ALONE != 0,
        })
    }

    /// `ReferenceType`.
    fn type_command(
        &self,
        env: &Env,
        class: &'static Class,
        number: u8,
        data: &mut In,
        out: &mut Out,
    ) -> Result<()> {
        match number {
            // Signature, SignatureWithGeneric
            1 => _ = out.text(&signature(class)),
            13 => _ = out.text(&signature(class)).text(&class.generic_signature()),
            // ClassLoader
            2 => {
                let loader = class.loader().object(env);
                out.u64(self.ids().of(env, loader));
            }
            // Modifiers
            3 => _ = out.u32(class.access_flags()),
            // Fields, FieldsWithGeneric
            4 | 14 => {
                out.list(class.fields(), |out, f| {
                    let descriptor = String::from_utf8_lossy(f.descriptor()).into_owned();
                    out.u64(field_id(f)).text(&f.name()).text(&descriptor);
                    if number == 14 {
                        out.text(&f.generic_signature());
                    }
                    out.u32(f.access_flags());
                });
            }
            // Methods, MethodsWithGeneric
            5 | 15 => {
                out.list(class.methods(), |out, m| {
                    out.u64(m.id.into()).text(&m.name()).text(&m.descriptor());
                    if number == 15 {
                        out.text(&m.generic_signature());
                    }
                    out.u32(m.access_flags());
                });
            }
            // GetValues
            6 => {
                let count = data.count()?;
                out.count(count);
                for _ in 0..count {
                    let field = field_of(class, data.u64()?)?;
                    if !field.is_static() {
                        return Err(Fault::InvalidFieldId);
                    }
                    let order = crate::api::order(field);
                    let value = env.load_value(class.object(), field.offset, field.letter(), order);
                    env.put_value(self, out, value);
                }
            }
            // SourceFile
            7 => _ = out.text(&class.source_file().ok_or(Fault::AbsentInformation)?),
            // NestedTypes
            8 => {
                let inner = format!("{}$", signature(class).trim_end_matches(';'));
                let all: Vec<&Class> = env.vm().classes().iter().copied().collect();
                let found = all
                    .into_iter()
                    .filter(|c| c.class_loader_is(class) && c.descriptor().starts_with(inner.as_bytes()));
                out.list(found, |out, c| _ = out.u8(type_tag(c)).u64(type_id(c)));
            }
            // Status
            9 => _ = out.u32(status(class)),
            // Interfaces
            10 => _ = out.list(class.own_interfaces(), |out, c| _ = out.u64(type_id(c))),
            // ClassObject
            11 => {
                let id = self.ids().of(env, class.object());
                out.u64(id);
            }
            // SourceDebugExtension
            12 => _ = out.text(&class.source_table().ok_or(Fault::AbsentInformation)?),
            // Instances
            16 => {
                let most = data.u32()? as usize;
                let found = env.instances(class, most);
                out.list(found, |out, o| env.put_value(self, out, Value::Ref(o)));
            }
            _ => return Err(Fault::NotImplemented),
        }
        Ok(())
    }
}

/// `Method`.
fn method_command(method: &'static Method, number: u8, out: &mut Out) -> Result<()> {
    let units = || method.code().map_or(0, |c| c.insns.len() as u32);
    match number {
        // LineTable
        1 => {
            if method.code().is_none() {
                out.u64(u64::MAX).u64(u64::MAX).u32(0);
                return Ok(());
            }
            out.u64(0).u64(units().saturating_sub(1).into());
            out.list(lines(method), |out, (at, line)| _ = out.u64(at.into()).u32(line));
        }
        // VariableTable, VariableTableWithGeneric
        2 | 5 => {
            let registers = u32::from(method.code().ok_or(Fault::AbsentInformation)?.registers);
            out.u32(method.ins.into());
            out.list(variables(method).ok_or(Fault::AbsentInformation)?, |out, v| {
                out.u64(v.start.into()).text(&v.name).text(&v.descriptor);
                if number == 5 {
                    out.text(&v.generic);
                }
                out.u32(v.end.min(units()) - v.start).u32(slot_of(method, v.register, registers));
            });
        }
        // Bytecodes
        3 => {
            let code = method.code().map_or(&[][..], |c| c.insns);
            out.count(code.len() * 2);
            code.iter().for_each(|unit| out.0.extend(unit.to_le_bytes()));
        }
        // IsObsolete: classes stay as they are
        4 => _ = out.flag(false),
        _ => return Err(Fault::NotImplemented),
    }
    Ok(())
}

impl Class {
    fn class_loader_is(&self, other: &Class) -> bool {
        std::ptr::eq(self.loader(), other.loader())
    }
}
