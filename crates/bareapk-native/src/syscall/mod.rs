//! System calls of arm64 Linux, on top of `bareapk-os`.
//!
//! Each group of calls has a file. A call that nobody has written is counted by name and answers `ENOSYS`, as an old kernel
//! does. Calls that Android forbids to apps answer as its filter does.

mod files;
mod io;
mod memory;
mod network;
mod process;
pub(crate) mod threads;
mod time;

use std::sync::atomic::Ordering;

use bareapk_os::{Errno, Result};

use crate::signal::{self, SA_RESTART};
use crate::thread::{Exit, Thread};

/// Arguments of a call, `x0` to `x5`.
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

/// Runs the call that a thread asks for with `SVC`. Returns when the thread or the process ends.
pub fn enter(t: &mut Thread) -> Option<Exit> {
    t.process().system_calls.fetch_add(1, Ordering::Relaxed);
    let number = t.cpu.x[8] as u32;
    let a: Args = [t.cpu.x[0], t.cpu.x[1], t.cpu.x[2], t.cpu.x[3], t.cpu.x[4], t.cpu.x[5]];
    let result = dispatch(t, number, a);
    match result {
        Ok(Answer::Value(v)) => t.cpu.x[0] = v,
        Ok(Answer::Done) => {}
        Ok(Answer::Exit(e)) => return Some(e),
        Err(Errno::EINTR) if restarts(number) => {
            // The call begins again after the handler, if that wants it. Without a handler nobody notices the pause, unless
            // the host has asked for the interruption.
            match signal::waiting(t) {
                Some(h) if h.flags & SA_RESTART != 0 => t.cpu.pc -= 4,
                _ => t.cpu.x[0] = Errno::EINTR.as_syscall() as u64,
            }
        }
        Err(e) => t.cpu.x[0] = e.as_syscall() as u64,
    }
    None
}

/// Calls that the kernel begins again after a handler with `SA_RESTART`.
fn restarts(number: u32) -> bool {
    // read, write and their relatives, wait, flock, connect, accept, send and receive, futex without a time.
    matches!(number, 32 | 56 | 63..=66 | 71 | 95 | 98 | 202 | 203 | 206 | 207 | 211 | 212 | 242 | 260)
}

fn dispatch(t: &mut Thread, number: u32, a: Args) -> Result<Answer> {
    let all = [
        files::call as fn(&mut Thread, u32, Args) -> Option<Result<Answer>>,
        io::call,
        memory::call,
        threads::call,
        time::call,
        process::call,
        network::call,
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
        270 | 271 => "process_vm",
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
