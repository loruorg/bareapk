//! Commands about the runtime as a whole.

use std::sync::atomic::Ordering::*;

use super::events::{Exceptions, Request, kind, policy};
use super::halt::lock;
use super::ids::{self, class_of, method_of, signature, status, type_id, type_tag};
use super::step::{Depth, Wanted, thread_number};
use super::wire::{Fault, In, Out, Result};
use super::{Answer, Session, User};
use crate::Env;
use crate::class::Class;
use crate::object::{Ref, Value};

/// In the order of the protocol. True: `VirtualMachine.CapabilitiesNew` has more than the seven of `Capabilities`.
const CAN: [bool; 32] = {
    let mut can = [false; 32];
    // The bytecode of methods, and strings in generic form come from the DEX file.
    can[2] = true;
    // Conditions on `this`.
    can[11] = true;
    can
};

impl Session {
    pub(super) fn machine(&self, env: &Env, number: u8, data: &mut In) -> Result<Answer> {
        let mut out = Out::default();
        let vm = env.vm();
        match number {
            // Version
            1 => {
                let text = "BareAPK, a runtime for Android apps";
                out.text(text).u32(1).u32(8).text("8").text("BareAPK");
            }
            // ClassesBySignature
            2 => {
                let wanted = data.text()?;
                let found: Vec<&Class> =
                    vm.classes().iter().copied().filter(|c| c.descriptor() == wanted.as_bytes()).collect();
                out.list(found, |out, c| _ = out.u8(type_tag(c)).u64(type_id(c)).u32(status(c)));
            }
            // AllClasses, AllClassesWithGeneric
            3 | 20 => {
                let all: Vec<&Class> = vm.classes().iter().copied().filter(|c| !c.is_primitive()).collect();
                out.list(all, |out, c| {
                    out.u8(type_tag(c)).u64(type_id(c)).text(&signature(c));
                    if number == 20 {
                        out.text("");
                    }
                    out.u32(status(c));
                });
            }
            // AllThreads
            4 => {
                let all = env.with_all_stopped(|all| {
                    let mut ids = self.ids();
                    let peers = all.iter().map(|t| t.peer.get()).filter(|p| !p.is_null());
                    peers.map(|p| ids.of(env, p)).collect::<Vec<_>>()
                });
                out.list(all, |out, id| _ = out.u64(id));
            }
            // TopLevelThreadGroups
            5 => {
                let group: Ref =
                    env.ask_java(|| env.static_field("java/lang/ThreadGroup", "systemThreadGroup"))?;
                let id = self.ids().of(env, group);
                out.u32(1).u64(id);
            }
            // Dispose
            6 => return Ok(Answer::Last(out)),
            // IDSizes
            7 => _ = out.u32(8).u32(8).u32(8).u32(8).u32(8),
            // Suspend
            8 => {
                env.use_interpreter(User::Debugger);
                env.hold_others();
            }
            // Resume
            9 => env.release_all(),
            // Exit
            10 => {
                let code = data.u32()? as i32;
                self.reply_and_exit(env, code);
                return Ok(Answer::Last(out));
            }
            // CreateString
            11 => {
                let text = data.text()?;
                let string = env.ask_java(|| env.new_string(&text))?;
                // Nothing else names it, so it stays until the debugger gives it up.
                let mut ids = self.ids();
                let id = ids.of(env, string);
                ids.keep(env, id, true);
                out.u64(id);
            }
            // Capabilities, CapabilitiesNew
            12 => CAN[..7].iter().for_each(|c| _ = out.flag(*c)),
            17 => CAN.iter().for_each(|c| _ = out.flag(*c)),
            // ClassPaths
            13 => {
                let paths: Vec<&str> = vm.options.class_path.split(':').filter(|p| !p.is_empty()).collect();
                out.text("/").list(paths, |out, p| _ = out.text(p)).u32(0);
            }
            // DisposeObjects
            14 => {
                for _ in 0..data.count()? {
                    let (id, _count) = (data.u64()?, data.u32()?);
                    self.ids().forget(id);
                }
            }
            // HoldEvents, ReleaseEvents: events wait for each other anyway
            15 | 16 => {}
            // InstanceCounts
            21 => {
                let classes =
                    (0..data.count()?).map(|_| class_of(env, data.u64()?)).collect::<Result<Vec<_>>>()?;
                let counts = classes.iter().map(|c| env.instances(c, 0).len() as u64).collect::<Vec<_>>();
                out.list(counts, |out, n| _ = out.u64(n));
            }
            _ => return Err(Fault::NotImplemented),
        }
        Ok(Answer::Now(out))
    }

    fn reply_and_exit(&self, env: &Env, code: i32) {
        env.release_all();
        env.vm().exit(code);
    }

    /// `EventRequest`.
    pub(super) fn requests(&self, env: &Env, number: u8, data: &mut In) -> Result<Out> {
        let mut out = Out::default();
        match number {
            1 => {
                let request = self.read_request(env, data)?;
                let id = request.id;
                if request.kind != kind::THREAD_START && request.kind != kind::THREAD_END {
                    env.use_interpreter(User::Debugger);
                }
                if let Some((method, pc)) = request.place {
                    env.add_break(method, pc)?;
                }
                let wanted = request.step;
                lock(&self.requests).push(request.clone());
                if let Some(wanted) = wanted
                    && let Err(fault) = env.step_for(&request, wanted)
                {
                    lock(&self.requests).retain(|r| r.id != id);
                    return Err(fault);
                }
                out.u32(id);
            }
            2 => {
                let (_, id) = (data.u8()?, data.u32()?);
                let mut all = lock(&self.requests);
                let found = all.iter().position(|r| r.id == id).map(|at| all.remove(at));
                drop(all);
                found.iter().for_each(|r| self.undo(env, r));
            }
            3 => {
                let mut all = lock(&self.requests);
                let breaks: Vec<Request> = all.extract_if(.., |r| r.kind == kind::BREAK).collect();
                drop(all);
                breaks.iter().for_each(|r| self.undo(env, r));
            }
            _ => return Err(Fault::NotImplemented),
        }
        Ok(out)
    }

    /// Takes back what a request has changed.
    pub(super) fn undo(&self, env: &Env, request: &Request) {
        if let Some((method, pc)) = request.place {
            // The place was marked before, so this works.
            let _ = env.remove_break(method, pc);
        }
        let thread = request.step.and_then(|s| env.vm().threads.get(s.thread));
        thread.iter().for_each(|t| env.end_step(&t.held, Some(request.id)));
    }

    fn read_request(&self, env: &Env, data: &mut In) -> Result<Request> {
        let id = self.last_request.fetch_add(1, Relaxed) + 1;
        let mut request = Request { id, kind: data.u8()?, policy: data.u8()?, ..Request::default() };
        // `VM_END` comes without a request too.
        let known = [
            kind::STEP,
            kind::BREAK,
            kind::EXCEPTION,
            kind::THREAD_START,
            kind::THREAD_END,
            kind::CLASS_PREPARE,
            kind::CLASS_UNLOAD,
            kind::VM_END,
        ];
        if !known.contains(&request.kind) {
            return Err(Fault::NotImplemented);
        }
        if request.policy > policy::ALL {
            return Err(Fault::IllegalArgument);
        }
        for _ in 0..data.count()? {
            match data.u8()? {
                1 => request.count = Some(data.u32()?),
                3 => request.thread = Some(thread_number(env, self, data.u64()?)?),
                4 => request.class = Some(class_of(env, data.u64()?)?),
                5 => request.like.push(data.text()?),
                6 => request.unlike.push(data.text()?),
                7 => request.place = Some(self.read_place(env, data)?),
                8 => {
                    let class =
                        Some(data.u64()?).filter(|c| *c != 0).map(|c| class_of(env, c)).transpose()?;
                    request.exceptions =
                        Some(Exceptions { class, caught: data.flag()?, uncaught: data.flag()? });
                }
                10 => {
                    let thread = thread_number(env, self, data.u64()?)?;
                    let by_line = data.u32()? == 1;
                    let depth = match data.u32()? {
                        0 => Depth::Into,
                        1 => Depth::Over,
                        2 => Depth::Out,
                        _ => return Err(Fault::IllegalArgument),
                    };
                    request.step = Some(Wanted { thread, by_line, depth });
                }
                11 => request.instance = Some(data.u64()?),
                _ => return Err(Fault::NotImplemented),
            }
        }
        let is_whole = match request.kind {
            kind::BREAK => request.place.is_some(),
            kind::STEP => request.step.is_some(),
            _ => request.place.is_none() && request.step.is_none(),
        };
        if is_whole { Ok(request) } else { Err(Fault::IllegalArgument) }
    }

    fn read_place(&self, env: &Env, data: &mut In) -> Result<(&'static crate::Method, u32)> {
        let (_, class) = (data.u8()?, class_of(env, data.u64()?)?);
        let method = method_of(class, data.u64()?)?;
        Ok((method, u32::try_from(data.u64()?).map_err(|_| Fault::InvalidLocation)?))
    }

    /// A packet of the platform's `ddmc` package. Its Java code has the handlers.
    pub(super) fn chunk(&self, env: &Env, data: &mut In) -> Result<Out> {
        let (kind, count) = (data.u32()? as i32, data.count()?);
        let bytes: Vec<i8> = data.bytes(count)?.iter().map(|b| *b as i8).collect();
        let mut out = Out::default();
        env.ask_java(|| {
            let array = env.new_array_from(&bytes)?;
            const DISPATCH: &str = "(I[BII)Lorg/apache/harmony/dalvik/ddmc/Chunk;";
            let server = "org/apache/harmony/dalvik/ddmc/DdmServer";
            let chunk: Ref = env.call_static(server, "dispatch", DISPATCH, (kind, array, 0, count as i32))?;
            if chunk.is_null() {
                return Ok(());
            }
            let of_chunk = |name: &str| env.field::<i32>(chunk, name);
            let (kind, from, length) = (of_chunk("type")?, of_chunk("offset")?, of_chunk("length")?);
            let bytes = env.read_array::<i8>(env.field(chunk, "data")?)?;
            let part =
                usize::try_from(from).ok().and_then(|at| bytes.get(at..)?.get(..length.max(0) as usize));
            let part = part.ok_or_else(|| env.throw_argument("a chunk outside of its array"))?;
            out.u32(kind as u32).count(part.len());
            out.0.extend(part.iter().map(|b| *b as u8));
            Ok(())
        })?;
        Ok(out)
    }
}

impl Env {
    /// Runs something that can throw. The debugger hears of no exception that its own questions make.
    pub(super) fn ask_java<T>(&self, f: impl FnOnce() -> std::result::Result<T, crate::Thrown>) -> Result<T> {
        f().map_err(|thrown| {
            self.catch(thrown);
            Fault::Internal
        })
    }

    /// Objects of exactly this class, up to a number of them. Zero stands for all.
    pub(super) fn instances(&self, class: &Class, most: usize) -> Vec<Ref> {
        let vm = self.vm();
        let mut found = Vec::new();
        self.with_all_stopped(|_| {
            vm.heap().each_object(|o| {
                if (most == 0 || found.len() < most) && vm.class_at(o).id == class.id {
                    found.push(Ref::from_offset(o));
                }
            });
        });
        found
    }

    /// Writes a value that comes from an object or a register.
    pub(super) fn put_value(&self, session: &Session, out: &mut Out, value: Value) {
        ids::write_value(self, &mut session.ids(), out, value);
    }
}
