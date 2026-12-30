//! Guest signals: handlers, masks, and the frame that a handler finds on its stack.
//!
//! A signal of the guest is never a signal of the host. Other threads set a bit and wake the thread, and the thread itself
//! builds the frame before it goes on with guest code.

use std::sync::atomic::Ordering;

use bareapk_os::fault::{Fault, Kind};
use bareapk_os::{Errno, Result};
use parking_lot::Mutex;

use crate::a64::cpu::Cpu;
use crate::thread::{Exit, Thread};
use crate::user;

pub const SIGILL: i32 = 4;
pub const SIGTRAP: i32 = 5;
pub const SIGBUS: i32 = 7;
pub const SIGFPE: i32 = 8;
pub const SIGKILL: i32 = 9;
pub const SIGSEGV: i32 = 11;
pub const SIGCHLD: i32 = 17;
pub const SIGCONT: i32 = 18;
pub const SIGSTOP: i32 = 19;
pub const SIGURG: i32 = 23;
pub const SIGWINCH: i32 = 28;

pub const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;
const SA_RESTORER: u64 = 0x0400_0000;

const SIG_DFL: u64 = 0;
const SIG_IGN: u64 = 1;

/// `struct sigaction` of the kernel: handler, flags, restorer, mask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Handler {
    pub function: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}

pub struct Signals {
    handlers: Mutex<[Handler; 65]>,
}

impl Default for Signals {
    fn default() -> Signals {
        Signals { handlers: Mutex::new([Handler::default(); 65]) }
    }
}

impl Signals {
    pub fn get(&self, signal: i32) -> Handler {
        self.handlers.lock()[signal as usize]
    }

    pub fn set(&self, signal: i32, new: Handler) -> Handler {
        std::mem::replace(&mut self.handlers.lock()[signal as usize], new)
    }
}

/// The parts of `siginfo_t` that are used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub signal: i32,
    pub code: i32,
    /// The address of a fault, or the process and user that sent the signal.
    pub address: u64,
    /// `si_value`.
    pub value: u64,
}

impl Info {
    fn bytes(&self) -> [u8; 128] {
        let mut b = [0; 128];
        b[..4].copy_from_slice(&self.signal.to_le_bytes());
        b[8..12].copy_from_slice(&self.code.to_le_bytes());
        b[16..24].copy_from_slice(&self.address.to_le_bytes());
        b[24..32].copy_from_slice(&self.value.to_le_bytes());
        b
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AltStack {
    pub start: u64,
    pub size: u64,
}

impl AltStack {
    fn has(&self, sp: u64) -> bool {
        self.size != 0 && sp > self.start && sp <= self.start + self.size
    }
}

const fn bit(signal: i32) -> u64 {
    1 << (signal - 1)
}

/// These cannot be blocked.
pub const UNBLOCKABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// Sends a signal to one thread.
pub fn send(link: &crate::thread::ThreadLink, info: Info) {
    if info.signal == 0 {
        return;
    }
    let mut queue = link.queued.lock();
    let known = link.pending.fetch_or(bit(info.signal), Ordering::AcqRel) & bit(info.signal) != 0;
    // Signals from 32 on are counted, the others are only noted.
    if !known || info.signal >= 32 {
        queue.push(info);
    }
    drop(queue);
    link.poke();
}

/// Takes the next signal that `mask` lets through.
pub fn take(thread: &Thread, mask: u64) -> Option<Info> {
    let link = &thread.link;
    let ready = link.pending.load(Ordering::Acquire) & !mask;
    if ready == 0 {
        return None;
    }
    let signal = ready.trailing_zeros() as i32 + 1;
    let mut queue = link.queued.lock();
    let at = queue.iter().position(|i| i.signal == signal);
    let info = at.map_or(Info { signal, ..Info::default() }, |i| queue.remove(i));
    if !queue.iter().any(|i| i.signal == signal) {
        link.pending.fetch_and(!bit(signal), Ordering::AcqRel);
    }
    Some(info)
}

fn ignored_by_default(signal: i32) -> bool {
    matches!(signal, SIGCHLD | SIGCONT | SIGURG | SIGWINCH)
}

/// True when a signal that is waiting would run a handler or end the process.
pub fn waiting(thread: &Thread) -> Option<Handler> {
    let ready = thread.link.pending.load(Ordering::Acquire) & !thread.sigmask;
    (1..=64).filter(|s| ready & bit(*s) != 0).find_map(|s| {
        let h = thread.process().signals.get(s);
        let nothing = h.function == SIG_IGN || (h.function == SIG_DFL && ignored_by_default(s));
        (!nothing).then_some(h)
    })
}

/// Prepares the handlers of all signals that are waiting.
pub fn deliver(thread: &mut Thread) -> std::result::Result<(), Exit> {
    if thread.link.pending.load(Ordering::Acquire) & !thread.sigmask == 0 {
        restore_mask(thread);
        return Ok(());
    }
    while let Some(info) = take(thread, thread.sigmask) {
        raise(thread, info, false)?;
    }
    restore_mask(thread);
    Ok(())
}

/// The mask from before `sigsuspend` comes back when no handler has kept it.
fn restore_mask(thread: &mut Thread) {
    if let Some(m) = thread.saved_mask.take() {
        thread.sigmask = m;
    }
}

/// Lets a signal happen now. `forced` signals come from the instruction itself and cannot be ignored.
fn raise(thread: &mut Thread, info: Info, forced: bool) -> std::result::Result<(), Exit> {
    let signal = info.signal;
    let handler = thread.process().signals.get(signal);
    let blocked = thread.sigmask & bit(signal) != 0;
    if handler.function == SIG_IGN && !forced {
        return Ok(());
    }
    if handler.function <= SIG_IGN || (forced && blocked) {
        if !forced && ignored_by_default(signal) {
            return Ok(());
        }
        return Err(end(thread, &info, signal));
    }
    if handler.flags & SA_RESETHAND != 0 {
        thread.process().signals.set(signal, Handler::default());
    }
    if push_frame(thread, &info, &handler).is_err() {
        // The stack is used up or was never there.
        return Err(end(thread, &info, SIGSEGV));
    }
    thread.sigmask |= handler.mask & !UNBLOCKABLE;
    if handler.flags & SA_NODEFER == 0 {
        thread.sigmask |= bit(signal);
    }
    Ok(())
}

/// The signal ends the process. The report comes first, because the end of the session may end this program too.
fn end(thread: &mut Thread, info: &Info, signal: i32) -> Exit {
    let report = report(thread, info);
    thread.os().log_crash(signal, &report);
    thread.process().exit(128 + signal);
    Exit::Signal { number: signal, report: report.into() }
}

/// Offsets in the frame: `siginfo`, then `ucontext` with the registers.
const CONTEXT: u64 = 128;
const MASK: u64 = CONTEXT + 40;
const MACHINE: u64 = CONTEXT + 176;
const RESERVED: u64 = MACHINE + 288;
const FRAME: u64 = RESERVED + 4096;
/// Number of the record with the vector registers.
const FPSIMD: u32 = 0x4650_8001;

/// `mov x8, #139; svc #0`: unwinders know a signal frame by these two instructions.
const TRAMPOLINE: [u8; 8] = [0x68, 0x11, 0x80, 0xd2, 0x01, 0x00, 0x00, 0xd4];

fn push_frame(thread: &mut Thread, info: &Info, handler: &Handler) -> Result<()> {
    let c = &thread.cpu;
    let on_alt = thread.alt_stack.has(c.sp);
    let top = if handler.flags & SA_ONSTACK != 0 && thread.alt_stack.size != 0 && !on_alt {
        thread.alt_stack.start + thread.alt_stack.size
    } else {
        c.sp
    };
    // Below the frame of the kernel, a pair for the unwinder and the code that ends the handler.
    let record = (top & !15).checked_sub(32).ok_or(Errno::EFAULT)?;
    let frame = record.checked_sub(FRAME).ok_or(Errno::EFAULT)? & !15;
    let mut b = vec![0u8; FRAME as usize];
    let mut put = |at: u64, v: &[u8]| b[at as usize..at as usize + v.len()].copy_from_slice(v);
    put(0, &info.bytes());
    put(CONTEXT + 16, &thread.alt_stack.start.to_le_bytes());
    let state: u32 = if thread.alt_stack.size == 0 { 2 } else { on_alt as u32 };
    put(CONTEXT + 24, &state.to_le_bytes());
    put(CONTEXT + 32, &thread.alt_stack.size.to_le_bytes());
    put(MASK, &thread.saved_mask.unwrap_or(thread.sigmask).to_le_bytes());
    put(MACHINE, &info.address.to_le_bytes());
    for i in 0..31 {
        put(MACHINE + 8 + 8 * i, &c.x[i as usize].to_le_bytes());
    }
    put(MACHINE + 256, &c.sp.to_le_bytes());
    put(MACHINE + 264, &c.pc.to_le_bytes());
    put(MACHINE + 272, &(c.nzcv as u64).to_le_bytes());
    put(RESERVED, &FPSIMD.to_le_bytes());
    put(RESERVED + 4, &528u32.to_le_bytes());
    put(RESERVED + 8, &c.fpsr.to_le_bytes());
    put(RESERVED + 12, &c.fpcr.to_le_bytes());
    for i in 0..32 {
        put(RESERVED + 16 + 16 * i, &c.v[i as usize].to_le_bytes());
    }
    user::write_bytes(frame, &b)?;
    user::write_bytes(record, &[c.x[29], c.x[30]].map(u64::to_le_bytes).concat())?;
    user::write_bytes(record + 16, &TRAMPOLINE)?;
    let c = &mut thread.cpu;
    thread.saved_mask = None;
    c.x[0] = info.signal as u64;
    c.x[1] = frame;
    c.x[2] = frame + CONTEXT;
    c.x[29] = record;
    c.x[30] = if handler.flags & SA_RESTORER != 0 { handler.restorer } else { record + 16 };
    c.sp = frame;
    c.pc = handler.function;
    c.exclusive_size = 0;
    Ok(())
}

/// `rt_sigreturn`: the registers come back from the frame, with what the handler has changed in it.
pub fn end_handler(thread: &mut Thread) -> Result<()> {
    let frame = thread.cpu.sp;
    let b = user::read_bytes(frame, FRAME as usize)?;
    let word = |at: u64| u64::from_le_bytes(b[at as usize..at as usize + 8].try_into().unwrap_or([0; 8]));
    let attention = thread.cpu.attention;
    let mut c = Cpu { tpidr: thread.cpu.tpidr, tagging: thread.cpu.tagging, attention, ..Cpu::default() };
    for (i, x) in c.x[..31].iter_mut().enumerate() {
        *x = word(MACHINE + 8 + 8 * i as u64);
    }
    c.sp = word(MACHINE + 256);
    c.pc = word(MACHINE + 264);
    c.nzcv = word(MACHINE + 272) as u32 & 0xf000_0000;
    if word(RESERVED) as u32 == FPSIMD {
        let control = word(RESERVED + 8);
        c.fpsr = control as u32;
        c.fpcr = (control >> 32) as u32;
        for (i, v) in c.v.iter_mut().enumerate() {
            let at = RESERVED + 16 + 16 * i as u64;
            *v = word(at) as u128 | (word(at + 8) as u128) << 64;
        }
    }
    *thread.cpu = c;
    thread.sigmask = word(MASK) & !UNBLOCKABLE;
    Ok(())
}

/// Guest code has touched memory that it may not touch.
pub fn fault(thread: &mut Thread, f: &Fault) -> std::result::Result<(), Exit> {
    let area = thread.os().memory().area(f.address);
    let code = if area.is_some() { 2 } else { 1 };
    let (signal, code) = match f.kind {
        Kind::Unmapped | Kind::Denied => (SIGSEGV, code),
        // macOS gives this kind also for pages that do not allow the access. A page that allows all is behind the end of
        // its file.
        Kind::Bus if cfg!(target_vendor = "apple") && area.is_none_or(|a| !a.file || a.prot & 3 != 3) => {
            (SIGSEGV, code)
        }
        Kind::Bus => (SIGBUS, 2),
        Kind::Illegal => (SIGILL, 1),
        Kind::Arithmetic => (SIGFPE, 1),
        Kind::Trap => (SIGTRAP, 1),
    };
    raise(thread, Info { signal, code, address: f.address as u64, value: 0 }, true)
}

pub fn illegal(thread: &mut Thread) -> std::result::Result<(), Exit> {
    let address = thread.cpu.pc;
    raise(thread, Info { signal: SIGILL, code: 1, address, value: 0 }, true)
}

pub fn trap(thread: &mut Thread) -> std::result::Result<(), Exit> {
    let address = thread.cpu.pc;
    raise(thread, Info { signal: SIGTRAP, code: 1, address, value: 0 }, true)
}

/// An atomic access that crosses a border.
pub fn misaligned(thread: &mut Thread) -> std::result::Result<(), Exit> {
    let address = thread.cpu.pc;
    raise(thread, Info { signal: SIGBUS, code: 1, address, value: 0 }, true)
}

/// A place in guest code as a crash report shows it: file and offset.
pub fn place(thread: &Thread, address: u64) -> String {
    let areas = thread.os().memory().areas();
    let Some(a) = areas.iter().find(|a| (a.start as u64..a.end as u64).contains(&address)) else {
        return format!("{address:016x}");
    };
    // Offsets count from the first part of the library, as tools expect it.
    let first = areas
        .iter()
        .filter(|b| b.name == a.name && b.file && b.start <= a.start)
        .map(|b| b.start as u64)
        .min();
    let name = if a.name.is_empty() { "<anonymous>" } else { &a.name };
    format!("{:016x}  {name}", address - first.unwrap_or(a.start as u64))
}

/// Registers and stack of a thread, in the words of Android's crash reports.
pub fn report(thread: &Thread, info: &Info) -> String {
    let c = &thread.cpu;
    let mut s = format!(
        "pid: {}, tid: {}, name: {}\nsignal {} (code {}), fault addr {:016x}\n",
        thread.os().getpid(),
        thread.tid(),
        thread.link.task.name(),
        info.signal,
        info.code,
        info.address
    );
    if let Some(text) = thread.process().abort_message() {
        s += &format!("Abort message: '{text}'\n");
    }
    for row in 0..8 {
        let mut line = String::from("   ");
        for (i, x) in c.x[..31].iter().enumerate().skip(row * 4).take(4) {
            line += &format!(" x{i:<2} {x:016x}");
        }
        s += &line;
        s.push('\n');
    }
    if info.signal == SIGILL
        && let Ok(raw) = user::read::<u32>(c.pc)
    {
        s += &format!("    instruction {raw:08x}\n");
    }
    s += &format!("    sp  {:016x}  pc  {:016x}  nzcv {:x}\nbacktrace:\n", c.sp, c.pc, c.nzcv >> 28);
    let mut frame = c.x[29];
    let mut all = vec![c.pc, c.x[30]];
    while all.len() < 32 {
        let Ok([next, lr]) = user::read::<[u64; 2]>(frame) else { break };
        if lr == 0 || next <= frame {
            break;
        }
        if all.last() != Some(&lr) {
            all.push(lr);
        }
        frame = next;
    }
    for (i, at) in all.iter().enumerate() {
        s += &format!("    #{i:02} pc {}\n", place(thread, *at));
    }
    s
}
