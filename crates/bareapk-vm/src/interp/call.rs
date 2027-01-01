//! Calls: what a method needs before its first one, activations, and calls from Rust.

use std::cell::Cell;
use std::sync::atomic::Ordering::*;

use bareapk_dex::access;

use super::frame::{ENTRY, Frame};
use crate::class::at;
use crate::class::dexfile::NoCode;
use crate::class::{Class, Kind, Method, dotted, flag, mflag, mutf8_str, source_name};
use crate::object::Ref;
use crate::registry::{Ahead, NativeCode};
use crate::thread::POLL_DEBUG;
use crate::{Env, Thrown};

/// Finds the code of native methods that no crate has registered, for example in the libraries of an app.
pub trait NativeLinker: Send + Sync + 'static {
    /// The code of a native method, or None if no library has it.
    fn find(&self, env: &Env, method: &Method) -> Option<NativeCode>;

    /// `System.loadLibrary` and `System.load`: loads a file for the classes of a loader.
    /// The error is the text of the `UnsatisfiedLinkError`.
    fn load(&self, env: &Env, path: &str, loader: Ref, caller: Option<&Class>) -> Result<(), String>;

    /// `Os.setenv` or `Os.unsetenv` has changed a variable. Machine code has its own list of them.
    fn variable_changed(&self, env: &Env, name: &str, value: Option<&str>);

    /// Calls a function of a library with the address of an object that it frees, as `NativeAllocationRegistry` does. Libraries of
    /// apps use that class too. None when no library is there.
    fn free_with(&self, env: &Env, function: u64, object: u64) -> Option<Result<(), Thrown>>;
}

/// The code that made the linker often needs it too.
impl<T: NativeLinker + ?Sized> NativeLinker for std::sync::Arc<T> {
    fn find(&self, env: &Env, method: &Method) -> Option<NativeCode> {
        (**self).find(env, method)
    }

    fn load(&self, env: &Env, path: &str, loader: Ref, caller: Option<&Class>) -> Result<(), String> {
        (**self).load(env, path, loader, caller)
    }

    fn variable_changed(&self, env: &Env, name: &str, value: Option<&str>) {
        (**self).variable_changed(env, name, value);
    }

    fn free_with(&self, env: &Env, function: u64, object: u64) -> Option<Result<(), Thrown>> {
        (**self).free_with(env, function, object)
    }
}

impl Env {
    /// Makes a method ready to be called, or throws the reason why it cannot be.
    #[cold]
    #[inline(never)]
    pub(crate) fn prepare(&self, m: &'static Method) -> Result<(), Thrown> {
        if m.kind() == Kind::Abstract as u8 || m.is_abstract() && m.native().is_none() {
            let text = format!("abstract method \"{}\"", pretty(m));
            return Err(self.throw("java/lang/AbstractMethodError", &text));
        }
        if m.access & mflag::CONFLICT != 0 {
            let text = format!("Conflicting default method implementations {}", pretty(m));
            return Err(self.throw("java/lang/IncompatibleClassChangeError", &text));
        }
        if let Some(maker) = &self.vm().maker
            && (m.is_native() || m.native().is_some())
            && m.class().flags & flag::PROXY == 0
        {
            match self.vm().natives().entry_of(m).map_or(Ahead::No, |e| e.ahead) {
                Ahead::No if maker.surveys() && self.vm().natives().entry_of(m).is_some() => {
                    m.set_code_ahead(self.vm(), |env, m, args| {
                        env.vm().maker.iter().for_each(|maker| maker.note_call(m));
                        Ok(env.call_registered(m, args))
                    });
                }
                Ahead::No if self.vm().natives().entry_of(m).is_some() && maker.allows(m) => {}
                Ahead::No => return Err(self.refuse(maker, &format!("calls {}", m.full_name()))),
                Ahead::Runs => {}
                Ahead::RunsAgain => m.set_code_ahead(self.vm(), |env, m, args| env.call_noted(m, args)),
                Ahead::RunsIf(needs) => m.set_code_ahead(self.vm(), move |env, m, args| {
                    needs(env, args).map_or(Ok(()), |what| env.needs_session(&what))?;
                    Ok(env.call_registered(m, args))
                }),
            }
        }
        if let Some(code) = m.native() {
            if let Err(text) = code.check(m) {
                return Err(self.throw("java/lang/InternalError", &text));
            }
            m.kind.store(Kind::Native as u8, Release);
            return Ok(());
        }
        if m.is_native() {
            return self.link_native(m);
        }
        let verify = |e: bareapk_dex::Error| {
            self.throw("java/lang/VerifyError", &format!("Verifier rejected {}: {e}", pretty(m)))
        };
        let Some(file) = m.class().file() else {
            return Err(self.throw("java/lang/InternalError", &format!("{} has no code", m.full_name())));
        };
        let read = || file.code(m.code_off);
        let code = if file.has_parts() { self.blocking(read) } else { read() };
        let code = code.map_err(|error| match error {
            NoCode::Damaged(error) => verify(error),
            NoCode::Missing(text) => self.throw("java/lang/InternalError", &text),
        })?;
        code.check(&file.dex).map_err(verify)?;
        if code.ins != u16::from(m.ins) {
            let error =
                bareapk_dex::Error::Invalid { what: "number of arguments", offset: m.code_off as usize };
            return Err(verify(error));
        }
        // Several threads can get here at once, and all store the same.
        m.registers.store(code.registers, Relaxed);
        m.insns.store(at::offset_of(code.insns.as_ptr()), Relaxed);
        m.tables.store(at::offset_of(file.tables()), Relaxed);
        // The code of a synchronized method enters and leaves the monitor by its own instructions.
        m.kind.store(Kind::Bytecode as u8, Release);
        self.vm().note_prepared(m);
        Ok(())
    }

    fn link_native(&self, m: &'static Method) -> Result<(), Thrown> {
        if let Some(code) = self.vm().linker.get().and_then(|l| l.find(self, m)) {
            self.set_native(m, code)?;
            return Ok(());
        }
        // The linker can have thrown, for example from `JNI_OnLoad`.
        self.checked(())?;
        // An app may ask for a method of its own to learn that it has no library for this system.
        if m.class().loader().is_boot() {
            self.vm().note_missing(&m.full_name());
        }
        let text = format!("No implementation found for {}", pretty(m));
        Err(self.throw("java/lang/UnsatisfiedLinkError", &text))
    }

    /// Calls a native method of a start image for the first time in this session.
    pub(crate) fn call_first(&self, m: &Method, args: &[u32]) -> Result<u64, Thrown> {
        let Some(entry) = self.vm().natives().entry_of(m) else {
            // The key of the image says that the natives are the same.
            return Err(self.throw("java/lang/InternalError", &format!("no code for {}", m.full_name())));
        };
        let code = entry.code();
        self.vm().space().set_native(m.native.load(Relaxed), code);
        // SAFETY: the maker of the image has checked the types, and the arguments are those of this call.
        Ok(unsafe { code.call(self, m, args.as_ptr()) })
    }

    /// Gives a native method its code, as `RegisterNatives` does. It takes the place of earlier code.
    pub fn set_native(&self, method: &Method, code: NativeCode) -> Result<(), Thrown> {
        let m = self.keep_method(method);
        if !m.is_native() {
            let text = format!("{} is not native", pretty(m));
            return Err(self.throw("java/lang/NoSuchMethodError", &text));
        }
        if let Err(text) = code.check(m) {
            return Err(self.throw("java/lang/InternalError", &text));
        }
        // Another thread can be inside of the old code, so that one stays too.
        let code = self.vm().keep(code);
        let Some(at) = self.vm().space().add_native(code) else {
            return Err(self.throw("java/lang/OutOfMemoryError", "too many native methods"));
        };
        m.native.store(at, Release);
        m.kind.store(Kind::Native as u8, Release);
        Ok(())
    }

    /// Puts an activation with its arguments on the stack.
    fn push(&self, m: &'static Method, args: &[u32], flags: u32) -> Result<*mut Frame, Thrown> {
        if matches!(m.kind(), k if k == Kind::Slow as u8 || k == Kind::Abstract as u8) {
            self.prepare(m)?;
        }
        debug_assert_eq!(args.len(), usize::from(m.ins), "{m:?}");
        let ins = usize::from(m.ins);
        let count = usize::from(m.registers.load(Relaxed)).max(ins);
        let frame = self.top.get().cast::<Frame>();
        let regs = Frame::regs(frame);
        let end = regs.wrapping_add(count.next_multiple_of(2));
        if end > self.limit.get() {
            return Err(self.throw_stack_overflow());
        }
        // SAFETY: the range up to `end` is the free part of this thread's stack.
        unsafe {
            frame.write(Frame {
                prev: self.frame.get(),
                method: m,
                pc: Cell::new(m.insns()),
                tables: self.at(m.tables.load(Relaxed)).cast(),
                flags: Cell::new(flags),
                lock: Cell::new(Ref::NULL),
            });
            std::ptr::write_bytes(regs, 0, count - ins);
            std::ptr::copy_nonoverlapping(args.as_ptr(), regs.add(count - ins), ins.min(args.len()));
        }
        self.frame.set(frame);
        self.top.set(end);
        Ok(frame)
    }

    pub(crate) fn pop(&self, frame: *mut Frame) {
        // SAFETY: `frame` is the youngest activation of this thread.
        self.frame.set(unsafe { (*frame).prev });
        self.top.set(frame.cast());
    }

    #[cold]
    pub(crate) fn throw_stack_overflow(&self) -> Thrown {
        self.throw("java/lang/StackOverflowError", "stack size exceeded")
    }

    /// Enters the monitor of a synchronized native method whose activation is the youngest.
    fn lock_frame(&self, frame: *mut Frame, this: u32) {
        // SAFETY: `frame` is an activation of this thread.
        let f = unsafe { &*frame };
        let object = if f.method().is_static() { f.class().object() } else { Ref::from_offset(this) };
        self.monitor_enter(object);
        f.lock.set(object);
    }

    /// Runs the code of a native method whose activation is the youngest, and ends the activation.
    pub(crate) fn run_native(&self, frame: *mut Frame) -> u64 {
        // SAFETY: `frame` is an activation of this thread, and its registers are the arguments.
        unsafe {
            let m = (*frame).method();
            let args = Frame::regs(frame);
            let locked = m.access & access::SYNCHRONIZED != 0;
            if locked {
                self.lock_frame(frame, if m.ins > 0 { *args } else { 0 });
            }
            let code = m.native().expect("the kind of the method says that it has code");
            let out = code.call(self, m, args);
            if locked && self.monitor_exit((*frame).lock.get()).is_err() {
                // The exception says that the code left a monitor that it does not own.
            }
            self.pop(frame);
            out
        }
    }

    /// Calls exactly this method. `args` has all words, `this` first. Static initializers must have run.
    pub(crate) fn invoke_raw(&self, method: &Method, args: &[u32]) -> Result<u64, Thrown> {
        let m = self.keep_method(method);
        let scope = self.fresh.begin(false);
        let out = self.invoke_code(m, args)?;
        drop(scope);
        if self.fresh.is_on() && m.letters()[0] == b'L' {
            self.fresh.note(Ref::from_offset(out as u32));
        }
        Ok(out)
    }

    fn invoke_code(&self, m: &'static Method, args: &[u32]) -> Result<u64, Thrown> {
        if !self.has_host_stack() {
            return Err(self.throw_stack_overflow());
        }
        if m.is_constructor() && !m.is_static() && m.class().flags & flag::STRING != 0 {
            let text = format!("{} needs StringFactory", pretty(m));
            return Err(self.throw("java/lang/InternalError", &text));
        }
        if m.kind() == Kind::Slow as u8 {
            self.prepare(m)?;
        }
        if m.kind() == Kind::Bytecode as u8 && self.counts_call(m) {
            self.note_call(m);
        }
        if self.poll.load(Relaxed) & POLL_DEBUG != 0 {
            // Native code calls Java code in a thread that the debugger holds.
            self.stop_in_code();
        }
        if m.kind() == Kind::Compiled as u8 {
            debug_assert_eq!(args.len(), usize::from(m.ins), "{m:?}");
            return self.checked(self.run_compiled(m, args.as_ptr()));
        }
        let frame = self.push(m, args, ENTRY)?;
        if self.vm().debug.is_on() {
            self.watch_call();
        }
        let out = match m.kind() {
            k if k == Kind::Native as u8 => self.run_native(frame),
            _ => super::run(self, frame),
        };
        self.checked(out)
    }

    /// The method of `StringFactory` that does the work of a constructor of `String`.
    pub(crate) fn string_factory(&self, init: &'static Method) -> Result<&'static Method, Thrown> {
        // Classes have small numbers, so no other key looks like this.
        let key = 1 << 63 | u64::from(init.id);
        let slot = &self.call_cache[(init.id >> 4) as usize % crate::env::CALL_CACHE];
        let (known, method) = slot.get();
        if known == key {
            // SAFETY: only methods of the runtime are stored, and they live as long as it.
            return Ok(unsafe { &*method });
        }
        self.initialize(self.vm().known().string_factory)?;
        let method = self.vm().factory_of(init).ok_or_else(|| {
            self.throw("java/lang/InternalError", &format!("StringFactory has nothing for {}", pretty(init)))
        })?;
        slot.set((key, method));
        Ok(method)
    }
}

impl crate::Vm {
    pub(crate) fn factory_of(&self, init: &Method) -> Option<&'static Method> {
        let descriptor = init.descriptor();
        let params = &descriptor[..descriptor.len() - 1];
        let name = match params {
            "()" => "newEmptyString",
            p if p.starts_with("([B") => "newStringFromBytes",
            p if p.starts_with("([C") || p == "(II[C)" => "newStringFromChars",
            "([III)" => "newStringFromCodePoints",
            "(Ljava/lang/String;)" => "newStringFromString",
            "(Ljava/lang/StringBuffer;)" => "newStringFromStringBuffer",
            "(Ljava/lang/StringBuilder;)" => "newStringFromStringBuilder",
            _ => "",
        };
        self.known().string_factory.find_own_method(name, &format!("{params}Ljava/lang/String;"))
    }
}

/// `int java.lang.String.indexOf(java.lang.String, int)`, as messages of Android have it.
pub(crate) fn pretty(m: &Method) -> String {
    let (params, ret) = m.types();
    let params: Vec<String> = params.iter().map(|p| source_name(p)).collect();
    let class = dotted(m.class().descriptor());
    format!("{} {class}.{}({})", source_name(ret), mutf8_str(m.name_bytes()), params.join(", "))
}
