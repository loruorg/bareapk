//! Functions of the app's libraries that a looper calls.

use bareapk_native::Argument;
use bareapk_os::Fd;
use bareapk_vm::{Env, Thrown};

/// A function of a library of the app, with its arguments.
pub(crate) struct GuestCall {
    pub function: u64,
    pub arguments: Vec<Argument>,
    /// Runs when the function has returned.
    pub after: Option<Box<dyn FnOnce() + Send>>,
}

impl GuestCall {
    /// Runs the function on a thread of Java code.
    pub fn run(self, env: &Env) -> Result<u64, Thrown> {
        let jni = crate::session::session(env).code.jni();
        let jni = jni.ok_or_else(|| env.throw_state("no machine code runs"))?;
        let result = jni.call(env, self.function, |_| self.arguments);
        if let Some(after) = self.after {
            after();
        }
        result
    }
}

/// A descriptor of `ALooper_addFd`. Without a function, the poll returns `ident`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GuestWatch {
    pub ident: i32,
    pub events: i32,
    pub function: u64,
    pub data: u64,
}

impl GuestWatch {
    /// What the looper watches the descriptor for.
    pub fn events(&self) -> i32 {
        self.events
    }

    /// The call for a descriptor that has the events `seen`, if there is a function.
    pub fn call(&self, fd: Fd, seen: i32) -> Option<GuestCall> {
        let arguments = || vec![(fd as u64).into(), (seen as u64).into(), self.data.into()];
        let function = self.function;
        (function != 0).then(|| GuestCall { function, arguments: arguments(), after: None })
    }
}
