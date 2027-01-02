#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
// What only commands need stays in the parts that a device has without them.
#![cfg_attr(not(feature = "commands"), allow(dead_code))]

#[cfg(not(feature = "commands"))]
mod absent;
mod device;
mod io;
mod tasks;

#[cfg(feature = "commands")]
mod android;
#[cfg(feature = "commands")]
mod builtins;
#[cfg(feature = "commands")]
mod commands;
#[cfg(feature = "commands")]
mod expand;
#[cfg(feature = "commands")]
mod number;
#[cfg(feature = "commands")]
mod options;
#[cfg(feature = "commands")]
mod parse;
#[cfg(feature = "commands")]
mod pattern;
#[cfg(feature = "commands")]
mod run;
#[cfg(feature = "commands")]
mod start;
#[cfg(feature = "commands")]
mod terminal;
#[cfg(feature = "commands")]
mod test;
#[cfg(feature = "commands")]
mod time;
#[cfg(feature = "commands")]
mod tty;

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bareapk_os::{Actor, Fd, Os};
use parking_lot::Mutex;

#[cfg(not(feature = "commands"))]
pub use absent::ahead_of_greenwich;
#[cfg(not(feature = "commands"))]
pub use absent::is_command;
pub use device::{
    ActivityState, Answer, App, CallValue, Content, Device, Executable, Film, FilmSize, JavaProgram, Kind,
    Logged, Report, Row, Said, ScreenState, ServiceState, Tests,
};
use io::{Input, Output};
#[cfg(feature = "commands")]
pub use run::is_command;
pub use tasks::Tasks;
#[cfg(feature = "commands")]
pub use time::ahead_of_greenwich;

/// Who runs a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    /// Number of the user.
    pub uid: u32,
    /// Its name, as `id` prints it.
    pub name: &'static str,
}

impl User {
    /// The user of `adb shell`.
    pub const SHELL: User = User { uid: 2000, name: "shell" };
    /// The user of `adb root`.
    pub const ROOT: User = User { uid: 0, name: "root" };

    /// Who owns the files that this user makes. `None` is the app.
    pub fn actor(&self) -> Option<Actor> {
        /// The groups of `adb shell`, and `media_rw`: a phone checks rights in shared storage in another way, which lets
        /// this user in.
        const GROUPS: &[u32] =
            &[2000, 1004, 1007, 1011, 1015, 1023, 1028, 1078, 1079, 3001, 3002, 3003, 3006, 3009, 3011, 3012];
        match self.uid {
            0 => Some(Actor { uid: 0, gid: 0, groups: &[] }),
            2000 => Some(Actor { uid: 2000, gid: 2000, groups: GROUPS }),
            _ => None,
        }
    }

    /// The app itself, which starts programs with `Runtime.exec`.
    pub fn app(uid: u32) -> User {
        User { uid, name: "u0_a100" }
    }
}

/// Size of a terminal in letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    /// Letters in a line.
    pub columns: u16,
    /// Lines.
    pub rows: u16,
}

/// What a command reads and writes.
pub struct Streams {
    input: Input,
    output: Output,
    error: Output,
    terminal: Option<Size>,
    stop: Stopper,
    /// The process that the shell is, if it is one of the device.
    process: Option<i32>,
}

impl Streams {
    /// Streams of the caller. A write that fails ends the command, as a closed pipe does.
    pub fn new(
        input: impl Read + Send + 'static,
        output: impl Write + Send + 'static,
        error: impl Write + Send + 'static,
    ) -> Streams {
        Streams {
            input: Input::new(Box::new(input)),
            output: Output::new(Box::new(output)),
            error: Output::new(Box::new(error)),
            terminal: None,
            stop: Stopper::default(),
            process: None,
        }
    }

    /// Open files of the process that the command is. They stay open.
    pub fn of_files(os: &Arc<Os>, input: Fd, output: Fd, error: Fd) -> Streams {
        Streams {
            input: Input::descriptor(os, input),
            output: Output::descriptor(os, output),
            error: Output::descriptor(os, error),
            terminal: None,
            stop: Stopper::default(),
            process: Some(os.getpid()),
        }
    }

    /// Says that a person types and reads. The shell shows what is typed and lets it be changed, as a terminal does.
    #[must_use]
    pub fn terminal(mut self, size: Size) -> Streams {
        self.terminal = Some(size);
        self
    }

    /// A handle that ends the command from another thread.
    pub fn stopper(&self) -> Stopper {
        self.stop.clone()
    }
}

/// Ends a running command.
#[derive(Clone, Default)]
pub struct Stopper(Arc<Stopping>);

#[derive(Default)]
struct Stopping {
    is_stopped: AtomicBool,
    /// Only by a person, who can still go on with the shell.
    is_interrupted: AtomicBool,
    /// The line of a person that runs now, or the last one.
    line: Mutex<Option<Stopper>>,
    /// Work for the end, with its numbers.
    then: Mutex<(u64, Vec<(u64, Hook)>)>,
}

type Hook = Box<dyn FnOnce() + Send>;

/// Forgets the work of [`Stopper::then`] when it goes away.
pub struct Hooked {
    stopper: Stopper,
    number: u64,
}

impl Drop for Hooked {
    fn drop(&mut self) {
        self.stopper.0.then.lock().1.retain(|(number, _)| *number != self.number);
    }
}

impl Stopper {
    /// The command ends before its next step.
    pub fn stop(&self) {
        self.0.is_stopped.store(true, Ordering::SeqCst);
        if let Some(line) = self.0.line.lock().take() {
            line.stop();
        }
        let hooks = std::mem::take(&mut self.0.then.lock().1);
        hooks.into_iter().for_each(|(_, hook)| hook());
    }

    /// Ends only the line that a person has typed, as Control and C does, and the shell goes on. Programs of that line hear of
    /// it from the terminal. False when nobody types into this shell.
    pub fn interrupt(&self) -> bool {
        let line = self.0.line.lock();
        line.as_ref().is_some_and(|line| {
            line.0.is_interrupted.store(true, Ordering::SeqCst);
            true
        })
    }

    /// Begins the next line of a person.
    #[cfg(feature = "commands")]
    fn begin_line(&self) -> Stopper {
        let line = Stopper::default();
        *self.0.line.lock() = Some(line.clone());
        if self.is_stopped() {
            line.stop();
        }
        line
    }

    /// The program that was interrupted went on and has ended by itself, so the line goes on too.
    #[cfg(feature = "commands")]
    fn go_on(&self) {
        self.0.is_interrupted.store(false, Ordering::SeqCst);
    }

    /// If somebody has stopped the command.
    pub fn is_stopped(&self) -> bool {
        self.0.is_stopped.load(Ordering::SeqCst) || self.0.is_interrupted.load(Ordering::SeqCst)
    }

    /// Does this too when somebody stops the command, at once if that has happened already.
    #[must_use]
    pub fn then(&self, hook: impl FnOnce() + Send + 'static) -> Hooked {
        let mut then = self.0.then.lock();
        then.0 += 1;
        let number = then.0;
        if self.is_stopped() {
            drop(then);
            hook();
        } else {
            then.1.push((number, Box::new(hook)));
        }
        Hooked { stopper: self.clone(), number }
    }
}

/// Runs commands on a device.
pub struct Shell {
    device: Arc<dyn Device>,
    user: User,
}

impl Shell {
    /// A shell for a user.
    pub fn new(device: Arc<dyn Device>, user: User) -> Shell {
        Shell { device, user }
    }
}
