//! Guest signals: handlers, masks, and the frame that a handler finds on its stack.
//!
//! A signal of the guest is never a signal of the host. Other threads set a bit and wake the thread, and the thread itself
//! builds the frame before it goes on with guest code.

mod arm32;
mod arm64;
mod x86_64;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bareapk_os::Result;
use bareapk_os::fault::{Fault, Kind};
use parking_lot::Mutex;

use crate::abi::Abi;
use crate::process::Process;
use crate::thread::{Exit, Thread, ThreadLink};
use crate::{stop, user};

pub const SIGILL: i32 = 4;
pub const SIGTRAP: i32 = 5;
pub const SIGBUS: i32 = 7;
pub const SIGFPE: i32 = 8;
pub const SIGKILL: i32 = 9;
pub const SIGSEGV: i32 = 11;
pub const SIGPIPE: i32 = 13;
pub const SIGCHLD: i32 = 17;
pub const SIGCONT: i32 = 18;
pub const SIGSTOP: i32 = 19;
/// A program reads from a terminal that another one has.
pub const SIGTTIN: i32 = 21;
/// A program changes a terminal that another one has. The last of the signals that stop a process.
pub const SIGTTOU: i32 = 22;
pub const SIGURG: i32 = 23;
pub const SIGWINCH: i32 = 28;
const SIGSYS: i32 = 31;

pub const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;
const SA_RESTORER: u64 = 0x0400_0000;
const SA_SIGINFO: u64 = 4;
/// The parent wants no `SIGCHLD` when a child stops or goes on.
pub const SA_NOCLDSTOP: u64 = 1;

pub(crate) const SIG_DFL: u64 = 0;
pub(crate) const SIG_IGN: u64 = 1;

/// `struct sigaction` of the kernel: handler, flags, restorer, mask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Handler {
    pub function: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}

impl Handler {
    /// False when the signal is ignored, or does what it does without a handler.
    pub fn is_function(&self) -> bool {
        self.function > SIG_IGN
    }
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

    pub fn all(&self) -> [Handler; 65] {
        *self.handlers.lock()
    }

    pub fn put(&self, all: [Handler; 65]) {
        *self.handlers.lock() = all;
    }

    /// The signals that nobody wants to hear. They stay so in the next program of the process.
    pub fn ignored(&self) -> u64 {
        let all = self.handlers.lock();
        (1..=64).filter(|s| all[*s as usize].function == SIG_IGN).fold(0, |set, s| set | bit(s))
    }

    pub fn ignore(&self, set: u64) {
        let mut all = self.handlers.lock();
        for s in (1..=64).filter(|s| set & bit(*s) != 0) {
            all[s as usize].function = SIG_IGN;
        }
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

pub(crate) const fn bit(signal: i32) -> u64 {
    1 << (signal - 1)
}

/// These cannot be blocked.
pub const UNBLOCKABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// Sends a signal to one thread.
pub fn send(process: &Arc<Process>, link: &Arc<ThreadLink>, info: Info) {
    if info.signal == 0 {
        return;
    }
    let mut queue = link.queued.lock();
    let known = link.pending.fetch_or(bit(info.signal), Ordering::SeqCst) & bit(info.signal) != 0;
    // Signals from 32 on are counted, the others are only noted.
    if !known || info.signal >= 32 {
        queue.push(info);
    }
    drop(queue);
    link.poke();
    process.help(link);
}

/// Forgets the signals of a set that wait for a thread.
pub(crate) fn drop_all(link: &ThreadLink, set: u64) {
    let mut queue = link.queued.lock();
    queue.retain(|info| set & bit(info.signal) == 0);
    link.pending.fetch_and(!set, Ordering::AcqRel);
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

pub(crate) fn ignored_by_default(signal: i32) -> bool {
    // Those that can stop the process do not come here, see `stop`.
    const STOPS: std::ops::RangeInclusive<i32> = SIGSTOP..=SIGTTOU;
    matches!(signal, SIGCHLD | SIGCONT | SIGURG | SIGWINCH) || STOPS.contains(&signal)
}

/// The handler of a signal that is waiting and would run it or end the process.
pub fn waiting(thread: &Thread) -> Option<Handler> {
    effect(thread.process(), &thread.link, thread.sigmask)
}

/// The same for a thread that somebody else asks about. `mask` has the signals that it has blocked.
pub fn effect(process: &Process, link: &ThreadLink, mask: u64) -> Option<Handler> {
    let ready = link.pending.load(Ordering::SeqCst) & !mask;
    if ready == 0 {
        return None;
    }
    (1..=64).filter(|s| ready & bit(*s) != 0).find_map(|s| {
        let h = process.signals.get(s);
        let nothing = h.function == SIG_IGN || (h.function == SIG_DFL && ignored_by_default(s));
        (!nothing).then_some(h)
    })
}

/// Takes back the interrupt that came with the signals which the thread is about to handle. Otherwise the next call that waits
/// would end for no reason. Later signals set it again. In an app, Java code interrupts threads too, so there it stays.
pub(crate) fn settle(thread: &Thread) {
    if thread.process().is_program.load(Ordering::Relaxed) {
        thread.task().clear_interrupt();
    }
}

/// Prepares the handlers of all signals that are waiting.
pub fn deliver(thread: &mut Thread) -> std::result::Result<(), Exit> {
    if thread.link.pending.load(Ordering::Acquire) & !thread.sigmask == 0 {
        restore_mask(thread);
        return Ok(());
    }
    settle(thread);
    // One that stops the process can come after the last look for it. It stays for the next one.
    while let Some(info) = take(thread, thread.sigmask | stop::stopping(thread)) {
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
    // The end of a fork is not that of its parent.
    if thread.fork.is_none() {
        let _ = thread.process().died_of.set(signal);
        thread.process().exit(128 + signal);
    }
    Exit::Signal { number: signal, report: report.into() }
}

fn push_frame(thread: &mut Thread, info: &Info, handler: &Handler) -> Result<()> {
    match thread.abi() {
        Abi::Arm64 => arm64::push(thread, info, handler),
        Abi::X86_64 => x86_64::push(thread, info, handler),
        Abi::Arm32 => arm32::push(thread, info, handler),
    }
}

/// `rt_sigreturn`: the registers come back from the frame, with what the handler has changed in it.
/// Old frames of 32-bit Arm do not have the details of the signal, and then `full` is false.
pub fn end_handler(thread: &mut Thread, full: bool) -> Result<()> {
    match thread.abi() {
        Abi::Arm64 => arm64::pop(thread),
        Abi::X86_64 => x86_64::pop(thread),
        Abi::Arm32 => arm32::pop(thread, full),
    }
}

/// The top of the stack for a handler, and whether the thread is on the other stack already.
fn stack_for(thread: &Thread, handler: &Handler) -> (u64, bool) {
    let sp = thread.abi().sp(&thread.cpu);
    let on_alt = thread.alt_stack.has(sp);
    if handler.flags & SA_ONSTACK != 0 && thread.alt_stack.size != 0 && !on_alt {
        (thread.alt_stack.start + thread.alt_stack.size, on_alt)
    } else {
        (sp - thread.abi().red_zone(), on_alt)
    }
}

/// Guest code has touched memory that it may not touch.
pub fn fault(thread: &mut Thread, f: &Fault) -> std::result::Result<(), Exit> {
    let area = thread.process().os().memory().area(f.address);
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
        // Code that asks the kernel does not come here, because the engine answers it.
        Kind::SystemCall | Kind::Interrupt => (SIGSYS, 1),
    };
    // A guest with 32 bits knows only the lower half of an address.
    let address = if thread.abi().is_wide() { f.address as u64 } else { f.address as u32 as u64 };
    raise(thread, Info { signal, code, address, value: 0 }, true)
}

pub fn illegal(thread: &mut Thread) -> std::result::Result<(), Exit> {
    let address = thread.code_address();
    raise(thread, Info { signal: SIGILL, code: 1, address, value: 0 }, true)
}

pub fn arithmetic(thread: &mut Thread) -> std::result::Result<(), Exit> {
    let address = thread.code_address();
    raise(thread, Info { signal: SIGFPE, code: 1, address, value: 0 }, true)
}

pub fn trap(thread: &mut Thread) -> std::result::Result<(), Exit> {
    let address = thread.code_address();
    raise(thread, Info { signal: SIGTRAP, code: 1, address, value: 0 }, true)
}

/// An atomic access that crosses a border.
pub fn misaligned(thread: &mut Thread) -> std::result::Result<(), Exit> {
    let address = thread.code_address();
    raise(thread, Info { signal: SIGBUS, code: 1, address, value: 0 }, true)
}

/// A place in guest code as a crash report shows it: file and offset.
pub fn place(thread: &Thread, address: u64) -> String {
    let areas = thread.process().os().memory().areas();
    let address = if thread.abi().is_wide() { address } else { user::host(address & !1) };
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
        thread.task().name(),
        info.signal,
        info.code,
        info.address
    );
    if let Some(text) = thread.process().abort_message() {
        s += &format!("Abort message: '{text}'\n");
    }
    let names = register_names(thread.abi());
    for row in names.chunks(4).zip(c.x.chunks(4)) {
        let mut line = String::from("   ");
        for (name, x) in row.0.iter().zip(row.1) {
            line += &format!(" {name:<3} {x:016x}");
        }
        s += &line;
        s.push('\n');
    }
    if info.signal == SIGILL
        && let Ok(raw) =
            user::read::<u32>(if thread.abi().is_wide() { c.pc } else { thread.code_address() & !1 })
    {
        s += &format!("    instruction {raw:08x}\n");
    }
    let (sp, pc) = (thread.abi().sp(c), thread.code_address());
    let sp = if thread.abi().is_wide() { sp } else { sp as u32 as u64 };
    s += &format!("    sp  {sp:016x}  pc  {:016x}  nzcv {:x}\nbacktrace:\n", pc, c.nzcv >> 28);
    let mut all = vec![pc];
    all.extend(callers(thread, sp));
    for (i, at) in all.iter().enumerate() {
        s += &format!("    #{i:02} pc {}\n", place(thread, *at));
    }
    s
}

/// The addresses to which the function that runs now and those around it return.
fn callers(thread: &Thread, sp: u64) -> Vec<u64> {
    let c = &thread.cpu;
    // A function without a frame of its own comes back to the address in the link register, or on top of the stack.
    let (mut frame, back) = match thread.abi() {
        Abi::Arm64 => (c.x[29], c.x[30]),
        Abi::X86_64 => (c.x[5], user::read(sp).unwrap_or(0)),
        // T32 code keeps its frame in R7, A32 code in R11. The lowest bit of a return address tells which one the caller is.
        Abi::Arm32 => (if c.x[14] & 1 == 1 { c.x[7] } else { c.x[11] }, c.x[14]),
    };
    let mut all = vec![back];
    while all.len() < 31 {
        let Some([next, lr]) = frame_at(thread.abi(), frame) else { break };
        if lr == 0 || next <= frame {
            break;
        }
        if all.last() != Some(&lr) {
            all.push(lr);
        }
        frame = next;
    }
    all
}

/// The place in the code of the app that has called the function of the host.
pub(crate) fn caller(thread: &Thread) -> String {
    let sp = thread.abi().sp(&thread.cpu);
    let sp = if thread.abi().is_wide() { sp } else { sp as u32 as u64 };
    callers(thread, sp).first().map_or_else(String::new, |at| place(thread, *at))
}

/// The frame of the caller and the address to return to, from the frame at this address.
fn frame_at(abi: Abi, frame: u64) -> Option<[u64; 2]> {
    if abi.is_wide() {
        user::read(frame).ok()
    } else {
        user::read::<[u32; 2]>(frame as u32 as u64).ok().map(|both| both.map(u64::from))
    }
}

fn register_names(abi: Abi) -> &'static [&'static str] {
    match abi {
        Abi::Arm64 => &[
            "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13", "x14",
            "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28",
            "x29", "x30",
        ],
        Abi::X86_64 => &[
            "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
            "r14", "r15",
        ],
        Abi::Arm32 => {
            &["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "ip", "sp", "lr"]
        }
    }
}
