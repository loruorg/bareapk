#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod android;
mod builtins;
mod commands;
mod device;
mod expand;
mod io;
mod number;
mod options;
mod parse;
mod pattern;
mod run;
mod tasks;
mod terminal;
mod test;
mod time;

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bareapk_os::{Actor, Fd, Os, act_as};
use parking_lot::Mutex;

pub use device::{ActivityState, App, Content, Device, Executable, Film, FilmSize, Report, Row, Tests};
use io::{Input, Io, Output, Stop};
use run::Env;
pub use run::is_command;
pub use tasks::Tasks;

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
        }
    }

    /// Open files of the device. They stay open.
    pub fn of_files(os: &Arc<Os>, input: Fd, output: Fd, error: Fd) -> Streams {
        Streams {
            input: Input::descriptor(os, input),
            output: Output::descriptor(os, output),
            error: Output::descriptor(os, error),
            terminal: None,
            stop: Stopper::default(),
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
        let hooks = std::mem::take(&mut self.0.then.lock().1);
        hooks.into_iter().for_each(|(_, hook)| hook());
    }

    /// If somebody has stopped the command.
    pub fn is_stopped(&self) -> bool {
        self.0.is_stopped.load(Ordering::SeqCst)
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

    /// Runs a command line and gives its exit code.
    pub fn run(&self, command: &str, streams: Streams) -> i32 {
        let mut env = self.env(&streams);
        act_as(self.user.actor(), || code(env.run_text(command)))
    }

    /// Runs a program with arguments that are not taken apart, as `exec` does.
    pub fn exec(
        &self,
        arguments: &[String],
        folder: Option<&str>,
        values: &[(String, String)],
        streams: Streams,
    ) -> i32 {
        let mut env = self.env(&streams);
        for (name, value) in values {
            env.export(name, value);
        }
        if let Some(folder) = folder {
            env.folder = folder.to_owned();
        }
        act_as(self.user.actor(), || code(env.run_words(arguments)))
    }

    /// The path of a program with this name, or this path when there is one.
    pub fn find(&self, program: &str) -> Option<String> {
        run::find_program(&self.device.os(), program)
    }

    /// Reads commands from the input until it ends or `exit` comes.
    pub fn interact(&self, streams: Streams) -> i32 {
        let mut env = self.env(&streams);
        act_as(self.user.actor(), || match streams.terminal {
            Some(size) => terminal::interact(&mut env, size),
            None => {
                let done = env.follow_input();
                code(done)
            }
        })
    }

    fn env(&self, streams: &Streams) -> Env {
        let io =
            Io { input: streams.input.clone(), output: streams.output.clone(), error: streams.error.clone() };
        Env::new(self.device.clone(), self.user.clone(), io, streams.stop.clone())
    }
}

/// The exit code that others see.
fn code(done: io::Done) -> i32 {
    match done {
        Ok(code) | Err(Stop::Exit(code) | Stop::Return(code)) => code,
        // 128 and the number of `SIGPIPE`.
        Err(Stop::Closed) => 141,
        Err(Stop::Break(_) | Stop::Continue(_)) => 0,
    }
}
