//! Guest code that runs directly on x86-64 Linux: its own thread register, and system calls that come back to this program.
//!
//! The C library of the host finds the data of a thread through the segment register `fs`, and so does the one of the guest.
//! While guest code runs, `fs` belongs to the guest. The kernel does not change it for a signal, so the first thing that a
//! handler does is to put the value of the host back. It finds that in a [`Record`], to which `gs` points while guest code runs.

use std::arch::naked_asm;
use std::mem::offset_of;
use std::sync::OnceLock;

/// The signal of [`interrupt`]. By default, the system ignores it.
pub(super) const INTERRUPT: i32 = libc::SIGURG;

/// What `gs` points at while guest code runs. Zero in `gs` means that the thread is in code of the host.
#[repr(C)]
#[derive(Debug, Default)]
pub struct Record {
    /// The value of `fs` for code of the host.
    pub fs: u64,
    /// 1 while system calls of this thread come back as [`Kind::SystemCall`](super::Kind::SystemCall).
    pub refuse: u8,
}

/// True when programs may change `fs` and `gs` with instructions: processors from 2012 on, and kernels from 5.9 on.
pub fn is_able() -> bool {
    // SAFETY: the call only reads a value that the kernel has given to the program.
    unsafe { libc::getauxval(libc::AT_HWCAP2) & 2 != 0 }
}

/// Lets the kernel hand system calls of this thread back while `refuse` in the record is 1. False when it cannot.
///
/// # Safety
/// The record must live until the thread ends or calls this again.
pub unsafe fn watch(record: *const Record) -> bool {
    const PR_SET_SYSCALL_USER_DISPATCH: i32 = 59;
    const ON: u64 = 1;
    let Some((start, len)) = way_back() else { return false };
    // SAFETY: the kernel reads one byte of the record at each call.
    unsafe { libc::prctl(PR_SET_SYSCALL_USER_DISPATCH, ON, start, len, &raw const (*record).refuse) == 0 }
}

/// The code of the C library that ends a signal handler. It makes a system call that must always reach the kernel.
fn way_back() -> Option<(u64, u64)> {
    static PLACE: OnceLock<Option<(u64, u64)>> = OnceLock::new();
    *PLACE.get_or_init(|| {
        // Handler, flags, the code in question, mask.
        let mut now = [0u64; 4];
        // SAFETY: the kernel writes 32 bytes.
        let r = unsafe { libc::syscall(libc::SYS_rt_sigaction, libc::SIGSEGV, 0, &raw mut now, 8) };
        (r == 0 && now[2] != 0).then_some((now[2], 16))
    })
}

/// Lets a thread of this process stop, if it runs guest code. `thread` is its number in the kernel.
pub fn interrupt(thread: i32) {
    // SAFETY: a signal to a thread of this process. When the thread is gone, the call fails.
    unsafe { libc::syscall(libc::SYS_tgkill, libc::getpid(), thread, INTERRUPT) };
}

/// The number of the calling thread in the kernel.
pub fn thread() -> i32 {
    thread_local! {
        static NUMBER: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    }
    if NUMBER.get() == 0 {
        // SAFETY: the call only reads.
        NUMBER.set(unsafe { libc::syscall(libc::SYS_gettid) as i32 });
    }
    NUMBER.get()
}

/// The value of `fs` of this thread.
pub fn thread_register() -> u64 {
    let v: u64;
    // SAFETY: the callers have asked `is_able`, and the instruction only reads.
    unsafe { std::arch::asm!("rdfsbase {}", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

/// The start of every signal handler. It gives `fs` back to the host for the time of the handler.
#[unsafe(naked)]
pub(super) unsafe extern "C" fn entry(
    signal: i32,
    info: *mut libc::siginfo_t,
    context: *mut std::ffi::c_void,
) {
    naked_asm!(
        "push rbx",
        "push r12",
        "push r13",
        "rdgsbase rbx",
        "test rbx, rbx",
        "jz 2f",
        "rdfsbase r12",
        "mov r13b, [rbx + {refuse}]",
        "mov byte ptr [rbx + {refuse}], 0",
        "mov rax, [rbx + {fs}]",
        "wrfsbase rax",
        "call {handle}",
        "wrfsbase r12",
        "mov [rbx + {refuse}], r13b",
        "jmp 3f",
        "2:",
        "call {handle}",
        "3:",
        "pop r13",
        "pop r12",
        "pop rbx",
        "ret",
        fs = const offset_of!(Record, fs),
        refuse = const offset_of!(Record, refuse),
        handle = sym super::system::handle,
    )
}
