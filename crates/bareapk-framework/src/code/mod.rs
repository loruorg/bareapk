//! The machine code of an app: its libraries and programs.

mod calls;
pub(crate) mod programs;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bareapk_native::{Abi, Jni, Process, Setup, Start, engine};
use bareapk_vm::{Class, Env, Method, NativeCode, NativeLinker, Ref, Thrown, Vm};

use crate::session::Session;

pub(crate) use calls::{GuestCall, GuestWatch};

pub(crate) use crate::guest::{rate_changed, register};

/// Memory of the host that machine code can use.
pub(crate) type Lent = bareapk_native::Loan;

/// The types of machine code that run here, the best one first.
pub(crate) fn offered() -> Vec<String> {
    engine::offered().into_iter().map(|abi| abi.name().to_owned()).collect()
}

/// A type that would run here if the platform had its libraries, for an app that has machine code of the types `has`.
pub(crate) fn can_be_added(has: &[String]) -> Option<&'static str> {
    let has_code = |abi: &Abi| has.iter().any(|name| Abi::from_name(name) == Some(*abi));
    engine::offered().into_iter().find(has_code).map(Abi::name)
}

/// What runs the machine code of a session.
#[derive(Default)]
pub(crate) struct Code(OnceLock<Arc<Jni>>);

impl Code {
    /// Connects the machine code of the app with its runtime. A runtime has one app for its whole life.
    pub fn connect(&self, vm: &Arc<Vm>, session: &Session) {
        let runtime = Arc::downgrade(vm);
        let libraries = move || runtime.upgrade().map(|vm| crate::guest::libraries(&vm)).unwrap_or_default();
        let abi = session.app.abi.as_deref().and_then(Abi::from_name).unwrap_or_default();
        let code_folder = Some(session.app.made.path.join("code"));
        let commands = Some(programs::commands(vm));
        let start = Start { abi, code_folder, commands, ..Start::default() };
        let setup = Setup { start, libraries: Box::new(libraries) };
        self.0.get_or_init(|| Arc::new(Jni::new(vm, setup)));
    }

    pub fn jni(&self) -> Option<Arc<Jni>> {
        self.0.get().cloned()
    }

    /// There is none before the app loads its first library.
    fn process(&self) -> Option<&Arc<Process>> {
        self.0.get()?.process()
    }

    /// The function of a library for a native method.
    pub fn find(&self, env: &Env, method: &Method) -> Option<NativeCode> {
        self.0.get()?.find(env, method)
    }

    pub fn load(&self, env: &Env, path: &str, loader: Ref, caller: Option<&Class>) -> Result<(), String> {
        let jni = self.0.get().ok_or("no machine code runs")?;
        jni.load(env, path, loader, caller)
    }

    /// Lets another class loader load the libraries of an app that was stopped. `is_gone` picks them by their paths.
    pub fn forget(&self, is_gone: impl Fn(&str) -> bool) {
        if let Some(jni) = self.0.get() {
            jni.forget_libraries(is_gone);
        }
    }

    pub fn variable_changed(&self, env: &Env, name: &str, value: Option<&str>) {
        if let Some(jni) = self.0.get() {
            jni.variable_changed(env, name, value);
        }
    }

    pub fn free_with(&self, env: &Env, function: u64, object: u64) -> Option<Result<(), Thrown>> {
        self.0.get()?.free_with(env, function, object)
    }

    /// A copy of some bytes that it can read and write. None before the app loads its first library.
    pub fn lend(&self, bytes: Vec<u8>) -> Option<Lent> {
        self.process()?.lend(bytes).ok()
    }

    /// What it wanted and nobody has written, with the number of calls.
    pub fn missing(&self) -> Vec<(String, u64)> {
        self.process().map(|p| p.missing()).unwrap_or_default()
    }

    /// Lets none of it run until [`thaw`](Self::thaw).
    pub fn freeze(&self) {
        if let Some(process) = self.process() {
            process.freeze();
        }
    }

    pub fn thaw(&self) {
        if let Some(process) = self.process() {
            process.thaw();
        }
    }

    /// A signal from another process. By default it ends this one.
    pub fn signal(&self, signal: i32) {
        if let Some(jni) = self.0.get() {
            jni.signal(signal);
        }
    }

    /// The signal that has ended the process: a crash of machine code, or one from another process.
    pub fn died_of(&self) -> Option<i32> {
        self.0.get()?.died_of()
    }

    /// Ends it after the threads of the runtime, and waits until none of its threads is left. False when one hangs in the host
    /// and can still use the memory of the process.
    pub fn leave(&self, vm: &Vm, limit: Duration) -> bool {
        let Some(jni) = self.0.get() else {
            crate::guest::end(vm);
            return true;
        };
        jni.end(limit, || crate::guest::end(vm))
    }

    /// The names of the threads that run it, or can.
    pub fn threads(&self) -> Vec<String> {
        self.0.get().map(|jni| jni.threads()).unwrap_or_default()
    }

    /// The calling thread runs none of it any more.
    pub fn leave_thread(&self) {
        if let Some(jni) = self.0.get() {
            jni.leave_thread();
        }
    }

    /// Ends all threads that run it.
    pub fn end(&self, vm: &Vm) {
        if let Some(process) = self.process() {
            process.end();
        }
        crate::guest::end(vm);
    }
}
