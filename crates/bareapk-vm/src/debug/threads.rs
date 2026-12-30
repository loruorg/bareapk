//! Commands about threads, their groups and their activations.

use std::sync::Arc;
use std::sync::atomic::Ordering::*;

use super::halt::release;
use super::ids::object_tag;
use super::step::thread_number;
use super::types::{read_plain, register_of};
use super::wire::{Fault, In, Out, Result};
use super::{Session, User, events};
use crate::class::Method;
use crate::interp::frame::Frame;
use crate::object::{Ref, Value};
use crate::thread::{Activity, Shared};
use crate::{Env, Vm};

/// An activation of a stopped thread.
struct Active {
    method: &'static Method,
    pc: u32,
    /// None for machine code, whose registers nobody can find.
    frame: Option<*const Frame>,
}

/// All activations of a stopped thread, the youngest first.
fn active(thread: &Env) -> Vec<Active> {
    let mut walk = thread.frames();
    let mut all = Vec::new();
    while let Some((method, pc)) = walk.next() {
        all.push(Active { method, pc, frame: walk.record() });
    }
    all
}

impl Vm {
    fn shared(&self, number: u32) -> Result<Arc<Shared>> {
        self.threads.get(number).ok_or(Fault::InvalidThread)
    }
}

impl Session {
    pub(super) fn threads(&self, env: &Env, set: u8, number: u8, data: &mut In) -> Result<Out> {
        let mut out = Out::default();
        match set {
            11 => self.thread(env, number, data, &mut out)?,
            12 => self.group(env, number, data, &mut out)?,
            _ => self.frame(env, number, data, &mut out)?,
        }
        Ok(out)
    }

    /// `ThreadReference`.
    fn thread(&self, env: &Env, number: u8, data: &mut In, out: &mut Out) -> Result<()> {
        let id = data.u64()?;
        if number == 1 || number == 5 {
            // Threads that are over still have a name.
            let object = self.ids().object(env, id)?;
            if object.is_null() || object_tag(env, object) != b't' {
                return Err(Fault::InvalidThread);
            }
            let known = env.vm().known();
            let field = if number == 1 { known.thread_name } else { known.thread_group_of };
            let value: Ref = env.load_at(object, field, Relaxed);
            match number {
                1 => _ = out.text(&value.non_null().map_or(String::new(), |n| env.text(n).to_string())),
                _ => {
                    let id = self.ids().of(env, value);
                    out.u64(id);
                }
            }
            return Ok(());
        }
        let number_of_thread = match (number, thread_number(env, self, id)) {
            // Status of a thread that is over: zombie, and not held.
            (4, Err(_)) => {
                self.ids().object(env, id)?;
                out.u32(0).u32(0);
                return Ok(());
            }
            (_, found) => found?,
        };
        let shared = env.vm().shared(number_of_thread)?;
        match number {
            // Suspend
            2 => {
                env.use_interpreter(User::Debugger);
                env.with_all_stopped(|all| {
                    all.iter().filter(|t| t.tid() == number_of_thread).for_each(|t| t.hold());
                });
            }
            // Resume
            3 => {
                release(&shared);
                env.vm().debug.wake();
            }
            // Status
            4 => {
                let status = match shared.activity.load(Relaxed) {
                    a if a == Activity::Blocked as u8 => 3,
                    a if a == Activity::Waiting as u8 => 4,
                    a if a == Activity::TimedWaiting as u8 => 4,
                    _ => 1,
                };
                out.u32(status).u32(u32::from(shared.held.count.load(SeqCst) > 0));
            }
            // Frames, FrameCount
            6 | 7 => {
                if shared.held.count.load(SeqCst) == 0 {
                    return Err(Fault::ThreadNotSuspended);
                }
                let all = env.stopped_thread(number_of_thread, |t| {
                    active(t).into_iter().map(|a| (a.method, a.pc)).collect::<Vec<_>>()
                })?;
                if number == 7 {
                    out.count(all.len());
                    return Ok(());
                }
                let (first, count) = (data.u32()? as usize, data.u32()? as i32);
                let rest = all.get(first..).ok_or(Fault::NoMoreFrames)?;
                let part =
                    rest.get(..usize::try_from(count).unwrap_or(rest.len())).ok_or(Fault::InvalidLength)?;
                // The oldest one has the number 1, so numbers stay when the thread calls more methods.
                let numbers = (1..=all.len() as u64).rev().skip(first);
                out.list(part.iter().zip(numbers), |out, (place, number)| {
                    out.u64(number);
                    events::write_place(out, Some(*place));
                });
            }
            // Interrupt
            11 => shared.interrupt(),
            // SuspendCount
            12 => _ = out.u32(shared.held.count.load(SeqCst)),
            _ => return Err(Fault::NotImplemented),
        }
        Ok(())
    }

    /// `ThreadGroupReference`.
    fn group(&self, env: &Env, number: u8, data: &mut In, out: &mut Out) -> Result<()> {
        let id = data.u64()?;
        let group = self.ids().object(env, id)?;
        if group.is_null() || object_tag(env, group) != b'g' {
            return Err(Fault::InvalidObject);
        }
        match number {
            1 => {
                let name: Ref = env.ask_java(|| env.field(group, "name"))?;
                out.text(&name.non_null().map_or(String::new(), |n| env.text(n).to_string()));
            }
            2 => {
                let parent: Ref = env.ask_java(|| env.field(group, "parent"))?;
                let id = self.ids().of(env, parent);
                out.u64(id);
            }
            3 => {
                let of_group = env.vm().known().thread_group_of;
                let threads = env.with_all_stopped(|all| {
                    let mut ids = self.ids();
                    let peers = all.iter().map(|t| t.peer.get()).filter(|p| !p.is_null());
                    let own = peers.filter(|p| env.load_at::<Ref>(*p, of_group, Relaxed) == group);
                    own.map(|p| ids.of(env, p)).collect::<Vec<_>>()
                });
                let groups = env.ask_java(|| {
                    let count: i32 = env.field(group, "ngroups")?;
                    let list: Ref = env.field(group, "groups")?;
                    if list.is_null() {
                        return Ok(Vec::new());
                    }
                    Ok(env.elements::<Ref>(list)?.iter().take(count.max(0) as usize).collect::<Vec<_>>())
                })?;
                out.list(threads, |out, id| _ = out.u64(id));
                let mut ids = self.ids();
                out.list(groups, |out, g| _ = out.u64(ids.of(env, g)));
            }
            _ => return Err(Fault::NotImplemented),
        }
        Ok(())
    }

    /// `StackFrame`.
    fn frame(&self, env: &Env, number: u8, data: &mut In, out: &mut Out) -> Result<()> {
        let thread = thread_number(env, self, data.u64()?)?;
        if env.vm().shared(thread)?.held.count.load(SeqCst) == 0 {
            return Err(Fault::ThreadNotSuspended);
        }
        let id = data.u64()? as usize;
        // With the thread stopped, `f` can use the registers.
        let with = |f: &mut dyn FnMut(&Active) -> Result<()>| {
            env.stopped_thread(thread, |t| {
                let all = active(t);
                let at = all.len().checked_sub(id).filter(|_| id > 0).ok_or(Fault::InvalidFrameId)?;
                f(&all[at])
            })?
        };
        match number {
            // GetValues
            1 => {
                let wanted =
                    (0..data.count()?).map(|_| Ok((data.u32()?, data.u8()?))).collect::<Result<Vec<_>>>()?;
                let mut values = Vec::new();
                with(&mut |a| {
                    for (slot, tag) in &wanted {
                        values.push(read_register(env, a, *slot, *tag)?);
                    }
                    Ok(())
                })?;
                out.list(values, |out, v| env.put_value(self, out, v));
            }
            // SetValues
            2 => {
                let mut values = Vec::new();
                for _ in 0..data.count()? {
                    let (slot, tag) = (data.u32()?, data.u8()?);
                    values.push((slot, read_plain(self, env, data, tag)?));
                }
                with(&mut |a| values.iter().try_for_each(|(slot, v)| write_register(a, *slot, *v)))?;
            }
            // ThisObject
            3 => {
                let mut this = Ref::NULL;
                with(&mut |a| {
                    if !a.method.is_static() && a.frame.is_some() {
                        this = match read_register(env, a, 0, b'L') {
                            Ok(Value::Ref(o)) => o,
                            _ => Ref::NULL,
                        };
                    }
                    Ok(())
                })?;
                env.put_value(self, out, Value::Ref(this));
            }
            _ => return Err(Fault::NotImplemented),
        }
        Ok(())
    }
}

/// The place of a register in an activation of the interpreter.
fn register(a: &Active, slot: u32, is_wide: bool) -> Result<*mut u32> {
    let frame = a.frame.ok_or(Fault::OpaqueFrame)?;
    let (at, count) = if a.method.is_native() {
        (slot, u32::from(a.method.ins))
    } else {
        (register_of(a.method, slot)?, u32::from(a.method.registers.load(Relaxed)))
    };
    if at + u32::from(is_wide) >= count {
        return Err(Fault::InvalidSlot);
    }
    Ok(Frame::regs(frame.cast_mut()).wrapping_add(at as usize))
}

fn read_register(env: &Env, a: &Active, slot: u32, tag: u8) -> Result<Value> {
    let is_wide = matches!(tag, b'J' | b'D');
    let place = register(a, slot, is_wide)?;
    // SAFETY: the thread is stopped, and the place is in its activation, with the next word if the value has two.
    let raw = unsafe { if is_wide { place.cast::<u64>().read_unaligned() } else { place.read().into() } };
    let letter = if b"ZBCSIJFD".contains(&tag) { tag } else { b'L' };
    // A register that no code reads any more can have the place of an object that is gone.
    if letter == b'L' && raw != 0 && !env.vm().heap().is_object(raw as u32) {
        return Err(Fault::InvalidSlot);
    }
    Ok(Value::from_raw(letter, raw))
}

fn write_register(a: &Active, slot: u32, value: Value) -> Result<()> {
    let is_wide = matches!(value, Value::Long(_) | Value::Double(_));
    let place = register(a, slot, is_wide)?;
    let raw = value.to_raw();
    // SAFETY: as in `read_register`. The thread reads its registers from there when it goes on.
    unsafe { if is_wide { place.cast::<u64>().write_unaligned(raw) } else { place.write(raw as u32) } };
    Ok(())
}

impl Env {
    /// Looks at one thread while all stand still.
    fn stopped_thread<R>(&self, number: u32, f: impl FnOnce(&Env) -> R) -> Result<R> {
        self.with_all_stopped(|all| all.iter().find(|t| t.tid() == number).map(|t| f(t)))
            .ok_or(Fault::InvalidThread)
    }

    /// `this` of the youngest activation of this thread, or null.
    pub(super) fn this_object(&self) -> Ref {
        let all = active(self);
        let this = all.first().filter(|a| !a.method.is_static()).map(|a| read_register(self, a, 0, b'L'));
        match this {
            Some(Ok(Value::Ref(o))) => o,
            _ => Ref::NULL,
        }
    }
}
