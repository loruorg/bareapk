//! Programs that run beside the app, each as a process of its own. Those with machine code are run by the native side, and
//! those of the platform are commands of the shell.

use std::sync::{Arc, Weak};

use bareapk_native::HostLibrary;
use bareapk_native::program::{Call, Commands, Program, Stopper};
use bareapk_os::{Errno, Os};
use bareapk_shell::Streams;
use bareapk_vm::Vm;

pub(crate) const SIGKILL: i32 = 9;
/// Exit codes of programs that a signal has ended begin here.
const SIGNALS: i32 = 128;
/// Exit code of a program that nobody can run any more.
const NOT_FOUND: i32 = 127;

/// The commands of the shell for programs that start them.
#[derive(Debug)]
pub(crate) struct ShellCommands(pub Weak<Vm>);

impl Commands for ShellCommands {
    fn has(&self, path: &str) -> bool {
        path.contains('/') && bareapk_shell::is_command(path)
    }

    fn run(&self, os: &Arc<Os>, call: &Call, stop_with: &dyn Fn(Stopper)) -> i32 {
        let Some(shell) = self.0.upgrade().and_then(|vm| super::shell::of_app(&vm)) else { return NOT_FOUND };
        let streams = Streams::of_files(os, 0, 1, 2);
        let stopper = streams.stopper();
        let kernel = os.clone();
        stop_with(Box::new(move || {
            stopper.stop();
            // A command that waits for its input ends too.
            kernel.stop_threads();
        }));
        let mut arguments = vec![call.path.clone()];
        arguments.extend(call.arguments.iter().skip(1).cloned());
        let folder = String::from_utf8_lossy(&os.getcwd()).into_owned();
        shell.exec(&arguments, Some(&folder), &call.environment, streams)
    }

    fn libraries(&self) -> Vec<HostLibrary> {
        self.0.upgrade().map(|vm| crate::guest::libraries_of_program(&vm)).unwrap_or_default()
    }
}

/// Starts a program as a child of the app and gives its number.
pub(crate) fn start(vm: &Arc<Vm>, program: Program) -> Result<i32, Errno> {
    let jni = crate::session::of(vm).and_then(|session| session.jni()).ok_or(Errno::ENOEXEC)?;
    jni.start_program(program)
}

/// Waits for the end of a child and gives its exit code.
pub(crate) fn wait(os: &Os, pid: i32) -> i32 {
    loop {
        match os.wait_child(pid, 0) {
            Ok(Some((_, status))) if status & 0x7f == 0 => return status >> 8,
            Ok(Some((_, status))) => return SIGNALS + (status & 0x7f),
            Err(Errno::EINTR) if !os.has_ended() => {}
            _ => return SIGNALS + SIGKILL,
        }
    }
}
