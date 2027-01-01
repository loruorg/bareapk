//! Programs with machine code, and the commands of the shell that they start.

use std::sync::{Arc, Weak};

use bareapk_native::HostLibrary;
use bareapk_native::program::{Call, Commands, Program, Stopper};
use bareapk_os::{Errno, Os};
use bareapk_shell::{Executable, Streams};
use bareapk_vm::Vm;

/// Exit code of a program that nobody can run any more.
const NOT_FOUND: i32 = 127;
const SIGINT: i32 = 2;

/// The commands of the shell for programs that start them.
#[derive(Debug)]
struct ShellCommands(Weak<Vm>);

pub(super) fn commands(vm: &Arc<Vm>) -> Arc<dyn Commands> {
    Arc::new(ShellCommands(Arc::downgrade(vm)))
}

impl Commands for ShellCommands {
    fn has(&self, path: &str) -> bool {
        path.contains('/') && bareapk_shell::is_command(path)
    }

    fn run(&self, os: &Arc<Os>, call: &Call, stop_with: &dyn Fn(Stopper)) -> i32 {
        let shell = self.0.upgrade().and_then(|vm| crate::engine::shell::of_program(&vm, os.getuid()));
        let Some(shell) = shell else { return NOT_FOUND };
        let streams = Streams::of_files(os, 0, 1, 2);
        let stopper = streams.stopper();
        let kernel = os.clone();
        stop_with(Box::new(move |signal| {
            if signal == SIGINT && stopper.interrupt() {
                kernel.interrupt_threads();
                return true;
            }
            stopper.stop();
            // A command that waits for its input ends too.
            kernel.stop_threads();
            false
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
pub(crate) fn start(vm: &Arc<Vm>, program: Executable) -> Result<i32, Errno> {
    let jni = crate::session::of(vm).and_then(|session| session.code.jni()).ok_or(Errno::ENOEXEC)?;
    let Executable { path, arguments, environment, folder, files, user, joins } = program;
    let call = Call { path, arguments, environment };
    jni.start_program(Program { call, folder, files: files.to_vec(), user, joins })
}
