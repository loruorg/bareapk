//! System calls of Linux, on top of `bareapk-os`.
//!
//! The numbers are those of arm64. The calls of the other types get the numbers of arm64 first.
//!
//! Each group of calls has a file. A call that nobody has written is counted by name and answers `ENOSYS`, as an old kernel
//! does. Calls that Android forbids to apps answer as its filter does.

mod arm32;
mod files;
mod io;
mod memory;
mod network;
mod peek;
mod process;
pub(crate) mod threads;
mod time;
pub(crate) mod timers;
mod x86_64;

use std::sync::atomic::Ordering;

use bareapk_os::{Errno, Result};

use crate::abi::{Abi, x86};
use crate::signal::{self, Handler, SA_RESTART};
use crate::stop;
use crate::thread::{Exit, Thread};

/// Arguments of a call.
type Args = [u64; 6];

/// What a call gives back.
enum Answer {
    Value(u64),
    /// The registers are set already.
    Done,
    Exit(Exit),
}

impl From<u64> for Answer {
    fn from(v: u64) -> Answer {
        Answer::Value(v)
    }
}

impl From<usize> for Answer {
    fn from(v: usize) -> Answer {
        Answer::Value(v as u64)
    }
}

impl From<i32> for Answer {
    fn from(v: i32) -> Answer {
        Answer::Value(v as i64 as u64)
    }
}

impl From<u32> for Answer {
    fn from(v: u32) -> Answer {
        Answer::Value(v as u64)
    }
}

impl From<()> for Answer {
    fn from(_: ()) -> Answer {
        Answer::Value(0)
    }
}

fn ok(r: Result<impl Into<Answer>>) -> Result<Answer> {
    r.map(Into::into)
}

/// Runs the call that a thread asks for. Returns when the thread or the process ends.
pub fn enter(t: &mut Thread) -> Option<Exit> {
    let size = match t.abi() {
        Abi::X86_64 => 2,
        // The lowest bit of the address says that the instruction had 2 bytes.
        Abi::Arm32 if t.cpu.pc & 1 != 0 => 2,
        _ => 4,
    };
    serve(t, size)
}

/// The same for a system call of the C library that came without a signal, see `x86::direct::calls`.
pub fn enter_from_library(t: &mut Thread) -> Option<Exit> {
    // The function goes on behind the comparison of the result with the first error.
    let compare = |result| crate::x86::flags::compare(result, -4095i64 as u64);
    // A process or a thread that the call makes, and a parent that comes back later, have no error.
    t.cpu.host_flags = compare(0);
    let end = serve(t, 8);
    t.cpu.host_flags = compare(t.cpu.x[x86::RAX]);
    end
}

/// The call has an instruction of `size` bytes.
fn serve(t: &mut Thread, size: u64) -> Option<Exit> {
    t.process().system_calls.fetch_add(1, Ordering::Relaxed);
    t.link.task.note_work();
    let x = &t.cpu.x;
    let asked = x[x86::RAX];
    let first: Args = [x[0], x[1], x[2], x[3], x[4], x[5]];
    let (number, result) = match t.abi() {
        Abi::Arm64 => {
            let number = x[8] as u32;
            (number, dispatch(t, number, first))
        }
        Abi::X86_64 => {
            let a = [x[x86::RDI], x[x86::RSI], x[x86::RDX], x[x86::R10], x[8], x[9]];
            let (number, a) = x86_64::generic(x[x86::RAX] as u32, a);
            (number, dispatch(t, number, a))
        }
        Abi::Arm32 => {
            let number = x[7] as u32;
            arm32::call(t, number, first)
        }
    };
    match result {
        Ok(Answer::Value(v)) => t.cpu.x[0] = v,
        Ok(Answer::Done) => {}
        Ok(Answer::Exit(e)) => return Some(e),
        Err(Errno::EINTR) if restarts(number) || stops_unseen(number) => {
            let has_stood = stop::stop(t);
            // The call begins again after the handler, if that wants it. Without a handler nobody notices the pause, unless
            // the host has asked for the interruption.
            let handler = match signal::waiting(t) {
                None if has_stood => Some(Handler { flags: SA_RESTART, ..Handler::default() }),
                found => found.filter(|_| restarts(number)),
            };
            match handler {
                // The register for the result has the number of the call on x86, and it is still there.
                Some(h) if h.flags & SA_RESTART != 0 => {
                    t.cpu.pc -= size;
                    if t.abi() == Abi::X86_64 {
                        t.cpu.x[x86::RAX] = asked;
                    }
                }
                _ => t.cpu.x[0] = Errno::EINTR.as_syscall() as u64,
            }
        }
        Err(e) => {
            // An app gets only the error, because it has this signal blocked from its start.
            let is_program = t.process().is_program.load(Ordering::Relaxed);
            if e == Errno::EPIPE && is_program && writes(number) {
                let info = signal::Info { signal: signal::SIGPIPE, ..Default::default() };
                signal::send(t.process(), &t.link, info);
            }
            t.cpu.x[0] = e.as_syscall() as u64;
        }
    }
    if t.abi() == Abi::Arm32 {
        t.cpu.x[0] &= 0xffff_ffff;
    }
    None
}

/// write, writev, sendfile and splice. When nobody reads, they do not only fail, but also send a signal.
fn writes(number: u32) -> bool {
    matches!(number, 64 | 66 | 71 | 76)
}

/// Calls that the kernel begins again after a handler with `SA_RESTART`.
fn restarts(number: u32) -> bool {
    // ioctl, read, write and their relatives, wait, flock, connect, accept, send and receive, futex without a time.
    matches!(number, 29 | 32 | 56 | 63..=66 | 71 | 95 | 98 | 202 | 203 | 206 | 207 | 211 | 212 | 242 | 260)
}

/// More calls that begin again when the process has stood still, but not after a handler: pselect and ppoll.
fn stops_unseen(number: u32) -> bool {
    matches!(number, 72 | 73)
}

fn dispatch(t: &mut Thread, number: u32, a: Args) -> Result<Answer> {
    let all = [
        files::call as fn(&mut Thread, u32, Args) -> Option<Result<Answer>>,
        io::call,
        memory::call,
        threads::call,
        time::call,
        timers::call,
        process::call,
        network::call,
        peek::call,
    ];
    for f in all {
        if let Some(r) = f(t, number, a) {
            return r;
        }
    }
    let name = name(number);
    t.process().note_missing(format!("system call {number} ({name})"));
    Err(Errno::ENOSYS)
}

/// The name of a call, for messages.
pub fn name(number: u32) -> &'static str {
    match number {
        2000.. => "one that only x86 has",
        x86_64::FORK | x86_64::VFORK => "fork",
        0..=4 => "io_setup and others",
        5..=16 => "xattr",
        51 => "chroot",
        75..=77 => "splice",
        89 => "acct",
        104..=106 => "kexec and modules",
        116 => "syslog",
        117 => "ptrace",
        161 | 162 => "sethostname",
        170 | 171 => "settimeofday",
        180..=197 => "System V and POSIX queues",
        217..=219 => "keys",
        221 => "execve",
        224 | 225 => "swap",
        234 => "remap_file_pages",
        235..=239 => "NUMA",
        240 => "rt_tgsigqueueinfo",
        241 => "perf_event_open",
        262..=266 => "fanotify and handles",
        268 => "setns",
        272 => "kcmp",
        274 | 275 => "sched_attr",
        280 => "bpf",
        281 => "execveat",
        282 => "userfaultfd",
        288..=290 => "pkey",
        424 | 434 | 438 => "pidfd",
        425..=427 => "io_uring",
        435 => "clone3",
        437 => "openat2",
        449 => "futex_waitv",
        _ => "unknown",
    }
}
