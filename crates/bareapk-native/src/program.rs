//! Programs that run beside the app, each as a Linux process of its own: what `ProcessBuilder` starts, and what guest code
//! starts with `fork` and `execve`.
//!
//! All of them live in this program. A process has a kernel, a memory map and threads of its own, so its end gives back what
//! it had and leaves the others alone.

use std::fmt;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_os::abi::*;
use bareapk_os::{Actor, Child, ChildEnd, Errno, Fd, Os, fault};
use parking_lot::Mutex;

use crate::abi::Abi;
use crate::hostlib::HostLibrary;
use crate::process::{Process, Start};
use crate::signal::{self, Info};
use crate::syscall::threads::HOST_STACK;
use crate::thread::{Exit, Thread};

/// Exit code of a program that is there and cannot begin.
const NOT_BEGUN: i32 = 127;
/// So long a process that has ended waits for its threads.
const PATIENCE: Duration = Duration::from_secs(5);
/// A script can name a script, but not for ever.
const MOST_SCRIPTS: usize = 5;
/// The first line of a script counts so far.
const FIRST_LINE: usize = 256;

/// Programs of a phone that the host has in another form: the shell and its commands.
pub trait Commands: Send + Sync + fmt::Debug {
    /// True when there is one with this path.
    fn has(&self, path: &str) -> bool;

    /// Runs one to its end and gives its exit code. It has the descriptors 0, 1 and 2 of the process. `stop_with` hears
    /// first how to stop it.
    fn run(&self, os: &Arc<Os>, call: &Call, stop_with: &dyn Fn(Stopper)) -> i32;

    /// Libraries of the host for one program with machine code. It has no Java. What they lack is reported when it is called.
    fn libraries(&self) -> Vec<HostLibrary> {
        Vec::new()
    }
}

/// Tells a command of the host about a signal that would end a program. True when the command goes on all the same.
pub type Stopper = Box<dyn Fn(i32) -> bool + Send + Sync>;

/// What `execve` gets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Call {
    /// Guest path of the program.
    pub path: String,
    /// All arguments. The first is the name of the program.
    pub arguments: Vec<String>,
    /// All variables.
    pub environment: Vec<(String, String)>,
}

/// A program for a new process.
#[derive(Clone, Debug, Default)]
pub struct Program {
    pub call: Call,
    /// Guest path of its folder.
    pub folder: String,
    /// Descriptors of the parent that it has as 0, 1 and 2.
    pub files: Vec<Fd>,
    /// Its user, when that is not the one of the parent.
    pub user: Option<Actor>,
    /// The process whose group and session it joins, when that is not the parent.
    pub joins: Option<i32>,
}

/// Starts a program as a child of a process, and gives its number. [`Os::wait_child`] waits for its end, and
/// [`Os::signal_child`] sends it signals.
pub fn start(parent: &Arc<Os>, start: &Start, program: Program) -> Result<i32, Errno> {
    let mut call = program.call;
    let (os, end) = parent.child(Child {
        command_line: call.arguments.clone(),
        environment: call.environment.clone(),
        folder: program.folder,
        files: program.files,
        user: program.user,
        is_beside: false,
        joins: program.joins,
    })?;
    let kind = match Kind::of(&os, start, &mut call) {
        Ok(kind) => kind,
        Err(e) => {
            end.withdraw();
            // SAFETY: the process has no thread and no memory yet.
            unsafe { os.release() };
            return Err(e);
        }
    };
    os.set_command_line(call.arguments.clone());
    if let Some(main) = os.thread(os.getpid()) {
        main.set_name(call.path.rsplit('/').next().unwrap_or_default());
    }
    let pid = os.getpid();
    let next = Next { os, call, kind, masks: Masks::default() };
    let first = First::Program(next);
    Life { first, end, start: start.clone(), parent: parent.clone(), family: Weak::new() }.begin()?;
    Ok(pid)
}

/// Who runs a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Machine,
    Host,
}

impl Kind {
    /// Finds out what a file is. For a script, the call becomes that of its interpreter.
    pub fn of(os: &Arc<Os>, start: &Start, call: &mut Call) -> Result<Kind, Errno> {
        for _ in 0..MOST_SCRIPTS {
            if start.commands.as_ref().is_some_and(|c| c.has(&call.path)) {
                return Ok(Kind::Host);
            }
            let fd = os.open(&call.path, O_RDONLY | O_CLOEXEC, 0)?;
            let mut head = [0; FIRST_LINE];
            let read = os.pread(fd, &mut head, 0);
            let path = os.file(fd).map(|f| f.path());
            os.close(fd)?;
            // A folder has nothing to read, and it is no program.
            let head = &head[..read.map_err(|_| Errno::EACCES)?];
            os.access(&call.path, X_OK)?;
            if head.starts_with(b"\x7fELF") {
                call.path = path?;
                return if is_for(head, start.abi) { Ok(Kind::Machine) } else { Err(Errno::ENOEXEC) };
            }
            call.interpret(head)?;
        }
        Err(Errno::ELOOP)
    }
}

/// True when the header of an ELF file names a processor type.
fn is_for(head: &[u8], abi: Abi) -> bool {
    head.get(18..20).is_some_and(|b| u16::from_le_bytes([b[0], b[1]]) == abi.machine())
}

impl Call {
    /// Follows the first line of a script, `#!interpreter argument`.
    fn interpret(&mut self, head: &[u8]) -> Result<(), Errno> {
        let line = head.strip_prefix(b"#!").ok_or(Errno::ENOEXEC)?;
        let line = line.split(|b| matches!(b, b'\n' | b'\r' | 0)).next().unwrap_or_default();
        let line = String::from_utf8_lossy(line);
        let line = line.trim();
        let (interpreter, argument) = line.split_once([' ', '\t']).unwrap_or((line, ""));
        if interpreter.is_empty() {
            return Err(Errno::ENOEXEC);
        }
        let mut arguments = vec![interpreter.to_owned()];
        arguments.extend(Some(argument.trim().to_owned()).filter(|a| !a.is_empty()));
        arguments.push(std::mem::replace(&mut self.path, interpreter.to_owned()));
        arguments.extend(self.arguments.drain(..).skip(1));
        self.arguments = arguments;
        Ok(())
    }
}

/// What a program keeps of the signals of the one before it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Masks {
    pub blocked: u64,
    pub ignored: u64,
}

/// A program that begins in a process which is there already.
pub(crate) struct Next {
    pub os: Arc<Os>,
    pub call: Call,
    pub kind: Kind,
    pub masks: Masks,
}

/// What a process begins as.
pub(crate) enum First {
    Program(Next),
    /// The copy that `fork` makes, with its only thread.
    Copy(Box<Thread>),
}

impl First {
    fn os(&self) -> &Arc<Os> {
        match self {
            First::Program(next) => &next.os,
            First::Copy(main) => main.os(),
        }
    }
}

/// A process from its first program to its end.
pub(crate) struct Life {
    pub first: First,
    pub end: ChildEnd,
    pub start: Start,
    pub parent: Arc<Os>,
    /// The guest side of the parent, which hears `SIGCHLD`.
    pub family: Weak<Process>,
}

/// What signals from outside work on.
#[derive(Default)]
struct Now {
    process: Weak<Process>,
    /// The guest side of the parent, which hears `SIGCHLD`.
    family: Weak<Process>,
    stop: Option<Stopper>,
    /// Signals from before the program began.
    early: Vec<i32>,
    /// The signal that has ended the process from outside.
    killed: Option<i32>,
}

impl Now {
    fn hear(this: &Mutex<Now>, signal: i32) {
        let mut now = this.lock();
        if let Some(process) = now.process.upgrade() {
            if signal == signal::SIGKILL {
                now.killed = Some(signal);
                drop(now);
                process.exit(128 + signal);
                process.os().stop_threads();
            } else {
                drop(now);
                if signal == signal::SIGCONT {
                    process.go_on();
                }
                process.signal(Info { signal, ..Info::default() });
            }
        } else if let Some(stop) = &now.stop {
            if !signal::ignored_by_default(signal) && !stop(signal) {
                now.killed = Some(signal);
            }
        } else {
            now.early.push(signal);
        }
    }

    /// Gives the new program the signals that came before it.
    fn begin(this: &Mutex<Now>, set: impl FnOnce(&mut Now)) {
        let mut now = this.lock();
        set(&mut now);
        let early = std::mem::take(&mut now.early);
        drop(now);
        early.into_iter().for_each(|signal| Now::hear(this, signal));
    }

    /// Between two programs of a process.
    fn pause(this: &Mutex<Now>) -> Option<i32> {
        let mut now = this.lock();
        (now.process, now.stop) = (Weak::new(), None);
        now.killed
    }
}

/// The status of a process that has ended by itself, as `wait4` gives it.
pub(crate) fn status_of(code: i32) -> i32 {
    (code & 0xff) << 8
}

impl Life {
    /// Starts the thread that becomes the main thread of the process.
    pub fn begin(self) -> Result<(), Errno> {
        let name = format!("program {}", self.first.os().getpid());
        let thread = std::thread::Builder::new().name(name).stack_size(HOST_STACK);
        let now = Arc::new(Mutex::new(Now { family: self.family.clone(), ..Now::default() }));
        let hears = now.clone();
        // Not on the new thread: the parent can send a signal before that one runs.
        self.end.on_signal(Box::new(move |signal| Now::hear(&hears, signal)));
        let run = move || bareapk_mem::with_named_stack(|| self.run(&now));
        thread.spawn(run).map(drop).map_err(|_| Errno::EAGAIN)
    }

    fn run(self, now: &Mutex<Now>) {
        let mut first = self.first;
        let (os, status) = loop {
            let os = first.os().clone();
            os.become_main_thread();
            let (status, following) = match first {
                First::Copy(main) => {
                    // This thread is new, and it runs guest code at once.
                    fault::install();
                    live(*main, true, now)
                }
                First::Program(next) => {
                    os.task().set_name(next.call.path.rsplit('/').next().unwrap_or_default());
                    match next.kind {
                        Kind::Machine => machine(&next, &self.start, now),
                        Kind::Host => (host(&next, &self.start, now), None),
                    }
                }
            };
            let killed = Now::pause(now);
            match following {
                Some(following) if killed.is_none() => first = First::Program(following),
                _ => break (os, killed.unwrap_or(status)),
            }
        };
        self.parent.take_children(&os);
        os.stop_threads();
        // SAFETY: a command has used only files, and `live` waits for the threads before it lets the memory go. Whatever a
        // thread that is still there uses is not in the map any more.
        unsafe { os.release() };
        self.end.tell_after(status, || {
            if let Some(family) = self.family.upgrade() {
                family.hear_child();
            }
        });
    }
}

/// Runs a command of the host.
fn host(next: &Next, start: &Start, now: &Mutex<Now>) -> i32 {
    let Some(commands) = &start.commands else { return status_of(NOT_BEGUN) };
    status_of(commands.run(&next.os, &next.call, &|stop| Now::begin(now, |now| now.stop = Some(stop))))
}

/// Runs a program with machine code. Gives its status, and the program that it has put in its own place.
fn machine(next: &Next, start: &Start, now: &Mutex<Now>) -> (i32, Option<Next>) {
    let (os, call) = (&next.os, &next.call);
    let start = Start {
        environment: Some(call.environment.clone()),
        name: call.arguments.first().cloned(),
        arguments: call.arguments.iter().skip(1).cloned().collect(),
        ..start.clone()
    };
    let begun = Process::new(os.clone(), &start).and_then(|process| {
        process.add_libraries(start.commands.as_ref().map(|c| c.libraries()).unwrap_or_default())?;
        let main = process.main_thread(&call.path, &start)?;
        Ok((process, main))
    });
    let (process, mut main) = match begun {
        Ok(ready) => ready,
        Err(e) => {
            // The program is not there to say it itself. Without anybody who reads there is nothing to do.
            let _ = os.write(2, format!("{}: {e}\n", call.path).as_bytes());
            return (status_of(NOT_BEGUN), None);
        }
    };
    process.begin_program();
    process.signals.ignore(next.masks.ignored);
    main.sigmask = next.masks.blocked;
    live(main, false, now)
}

/// Runs the main thread of a process and waits for the others. Gives the status of the process, and the program that it has
/// put in its own place.
fn live(mut main: Thread, is_copy: bool, now: &Mutex<Now>) -> (i32, Option<Next>) {
    let (process, os) = (main.process().clone(), main.os().clone());
    let _ = process.parent.set(now.lock().family.clone());
    Now::begin(now, |now| now.process = Arc::downgrade(&process));
    let exit = main.run();
    drop(main);
    match exit {
        Exit::Thread(code) => {
            // The others go on without the main thread, and the last one ends the process.
            process.wait_for_threads(None);
            process.exit(code);
        }
        Exit::Gate(_) if is_copy => {
            // The function of the host that waits for this belongs to the parent.
            process.note_missing("a function of the host that ends in another process");
            let _ = process.died_of.set(signal::SIGKILL);
            process.exit(128 + signal::SIGKILL);
        }
        _ => process.exit(0),
    }
    os.stop_threads();
    let is_quiet = process.wait_for_threads(Some(PATIENCE));
    if !is_copy {
        // The translations of a copy are those of its parent.
        process.keep_code();
    }
    let code = process.exit_code().unwrap_or(0);
    let status = process.died_of.get().copied().unwrap_or(status_of(code));
    let following = process.next.lock().take();
    if is_quiet {
        // SAFETY: the main thread was this one, and all others have ended.
        unsafe { os.release() };
    } else {
        // A thread that hangs in the host can still touch its memory, so the memory stays.
        process.note_missing(format!("the end of a thread of {}", os.process_name()));
        os.keep_memory();
    }
    (status, following)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_name_their_interpreter() {
        let texts = |all: &[&str]| all.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
        let call = || Call { path: "/a/b.py".into(), arguments: texts(&["b", "1"]), environment: vec![] };
        let mut with = call();
        with.interpret(b"#! /bin/env  python x\nprint()").unwrap();
        assert_eq!(
            (with.path.as_str(), &with.arguments),
            ("/bin/env", &texts(&["/bin/env", "python x", "/a/b.py", "1"]))
        );
        let mut without = call();
        without.interpret(b"#!/bin/sh\n").unwrap();
        assert_eq!(without.arguments, texts(&["/bin/sh", "/a/b.py", "1"]));
        assert_eq!(call().interpret(b"echo 1\n"), Err(Errno::ENOEXEC));
        assert_eq!(call().interpret(b"#! \n"), Err(Errno::ENOEXEC));
    }

    #[test]
    fn files_are_for_one_processor() {
        let mut head = [0; 64];
        head[18] = 183;
        assert!(is_for(&head, Abi::Arm64) && !is_for(&head, Abi::X86_64) && !is_for(&head[..19], Abi::Arm64));
    }
}
