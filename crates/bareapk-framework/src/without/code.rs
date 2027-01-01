//! A build that runs no machine code of apps. They run in Java alone.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use bareapk_os::Fd;
use bareapk_vm::{Class, Env, Method, NativeCode, Ref, Registry, Thrown, Vm};

use crate::session::Session;

/// The type that the device names. Many apps have libraries for a small part of what they do, so an app that has them can be
/// installed, and it hears that they do not run when it loads one.
const NAMED: &str = "arm64-v8a";

pub(crate) fn offered() -> Vec<String> {
    vec![NAMED.to_owned()]
}

pub(crate) fn can_be_added(_: &[String]) -> Option<&'static str> {
    None
}

pub(crate) fn register(_: &mut Registry) {}

pub(crate) fn rate_changed(_: &Vm) {}

#[derive(Default)]
pub(crate) struct Code;

impl Code {
    pub fn connect(&self, _: &Arc<Vm>, _: &Session) {}

    pub fn find(&self, _: &Env, _: &Method) -> Option<NativeCode> {
        None
    }

    pub fn load(&self, _: &Env, path: &str, _: Ref, _: Option<&Class>) -> Result<(), String> {
        Err(format!("{path} has machine code, and this build of BareAPK runs apps without it"))
    }

    pub fn forget(&self, _: impl Fn(&str) -> bool) {}

    pub fn variable_changed(&self, _: &Env, _: &str, _: Option<&str>) {}

    pub fn free_with(&self, _: &Env, _: u64, _: u64) -> Option<Result<(), Thrown>> {
        None
    }

    pub fn missing(&self) -> Vec<(String, u64)> {
        Vec::new()
    }

    pub fn lend(&self, _: Vec<u8>) -> Option<Lent> {
        None
    }

    pub fn freeze(&self) {}

    pub fn thaw(&self) {}

    pub fn signal(&self, _: i32) {}

    pub fn died_of(&self) -> Option<i32> {
        None
    }

    pub fn threads(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn leave_thread(&self) {}

    pub fn leave(&self, _: &Vm, _: Duration) -> bool {
        true
    }

    pub fn end(&self, _: &Vm) {}
}

/// Nobody needs memory of the host.
pub(crate) struct Lent(Infallible);

impl Lent {
    pub fn address(&self) -> u64 {
        match self.0 {}
    }
}

/// Nobody has a function to call.
pub(crate) struct GuestCall(Infallible);

impl GuestCall {
    pub fn run(self, _: &Env) -> Result<u64, Thrown> {
        match self.0 {}
    }
}

/// Nobody has a function that waits for a descriptor.
#[derive(Clone, Copy)]
pub(crate) struct GuestWatch(Infallible);

impl GuestWatch {
    pub fn events(&self) -> i32 {
        match self.0 {}
    }

    pub fn call(&self, _: Fd, _: i32) -> Option<GuestCall> {
        match self.0 {}
    }
}

pub(crate) mod programs {
    use std::sync::Arc;

    use bareapk_os::Errno;
    use bareapk_shell::Executable;
    use bareapk_vm::Vm;

    pub(crate) fn start(_: &Arc<Vm>, _: Executable) -> Result<i32, Errno> {
        Err(Errno::ENOEXEC)
    }
}
