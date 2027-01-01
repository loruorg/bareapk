//! Runs x86-64 guests on the processor of the host, where their code lies.
//!
//! The way in loads the registers of the guest and jumps. Three things lead back out: the stub of a function of the host, a
//! system call, and a fault or a signal. The kernel hands system calls of guest code back as a signal, see
//! [`redirect`](bareapk_os::fault::redirect), except those of the C library, see [`calls`].

pub mod calls;
mod switch;

use std::cell::Cell;
use std::sync::OnceLock;

use bareapk_os::fault::{self, Action, Context, Fault, Kind, redirect};

use crate::cpu::{Cpu, Stop};
use switch::{EXTENDED, Switch, reason};

/// True when guests can run directly on this computer.
pub fn is_able() -> bool {
    static ABLE: OnceLock<bool> = OnceLock::new();
    *ABLE.get_or_init(|| {
        if !redirect::is_able() || !is_x86_feature_detected!("xsave") || !is_x86_feature_detected!("avx") {
            return false;
        }
        // A thread of its own, because the kernel keeps the setting for the thread that asks.
        let probe = std::thread::spawn(|| {
            let record = Box::leak(Box::new(redirect::Record::default()));
            // SAFETY: the record lives for ever.
            unsafe { redirect::watch(record) }
        });
        probe.join().unwrap_or(false)
    })
}

/// Runs `f`, which runs guest code, with a stack for signals of its own.
///
/// Rust's library takes that stack from a thread that ends, before the data of the thread goes. A guest that runs even later has
/// only its own stack, and when a page of that is packed, the system cannot tell the fault and ends the process.
pub fn with_signal_stack<R>(f: impl FnOnce() -> R) -> R {
    const SIZE: usize = 128 << 10;
    // SAFETY: plain calls with structures on this stack. The system no longer uses the mapping when it is given back.
    unsafe {
        let access = libc::PROT_READ | libc::PROT_WRITE;
        let place =
            libc::mmap(std::ptr::null_mut(), SIZE, access, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
        if place == libc::MAP_FAILED {
            return f();
        }
        let mut before: libc::stack_t = std::mem::zeroed();
        let new = libc::stack_t { ss_sp: place, ss_flags: 0, ss_size: SIZE };
        let is_set = libc::sigaltstack(&new, &mut before) == 0;
        let out = f();
        if is_set {
            libc::sigaltstack(&before, std::ptr::null_mut());
        }
        libc::munmap(place, SIZE);
        out
    }
}

/// Where the stubs of functions of the host jump to.
pub fn way_out() -> u64 {
    switch::addresses().leave
}

thread_local! {
    /// What guest code of this thread runs with.
    static RUNNING: Cell<*mut Switch> = const { Cell::new(std::ptr::null_mut()) };
    /// The record that the kernel looks at for this thread.
    static WATCHED: Cell<*const Switch> = const { Cell::new(std::ptr::null()) };
}

pub struct Engine {
    switch: Box<Switch>,
}

impl Engine {
    pub fn new() -> Engine {
        fault::add_handler(on_signal);
        Engine { switch: Switch::new() }
    }

    /// Runs until guest code calls the host or the kernel, faults, or is wanted by another thread.
    pub fn run(&mut self, cpu: &mut Cpu) -> Result<Stop, Fault> {
        let s = &mut *self.switch;
        if WATCHED.get() != &raw const *s {
            // SAFETY: `drop` takes the record away from the kernel.
            if !unsafe { redirect::watch(&s.record) } {
                return Ok(Stop::Undefined);
            }
            WATCHED.set(s);
        }
        s.record.fs = redirect::thread_register();
        let before = RUNNING.replace(s);
        let why = s.enter(cpu);
        RUNNING.set(before);
        // A thread that did not come to the guest has the same state as before.
        s.is_extended &= why != reason::HOST;
        match why {
            reason::HOST => Ok(Stop::Host(s.function as u16)),
            reason::ATTENTION => {
                cpu.attention = 0;
                Ok(Stop::Attention)
            }
            reason::SERVICE => Ok(Stop::Service),
            _ => Err(s.fault.take().unwrap_or(Fault { address: 0, pc: 0, kind: Kind::Illegal })),
        }
    }

    /// The whole state of the vector units. Changes count when the guest goes on.
    pub fn extended(&mut self, cpu: &Cpu) -> &mut [u8] {
        self.switch.extend(cpu);
        &mut self.switch.extended.0[..*EXTENDED.get_or_init(switch::extended_size)]
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if WATCHED.get() == &raw const *self.switch {
            WATCHED.set(std::ptr::null());
            let none: &'static redirect::Record = {
                static NONE: redirect::Record = redirect::Record { fs: 0, refuse: 0 };
                &NONE
            };
            // SAFETY: the record lives for ever.
            unsafe { redirect::watch(none) };
        }
    }
}

/// Takes the registers of the guest out of a signal, and lets the thread go on behind [`Switch::enter`].
fn on_signal(context: &mut Context<'_>, fault: &Fault) -> Action {
    let s = RUNNING.get();
    if s.is_null() {
        return Action::Pass;
    }
    // SAFETY: `run` has set the pointer for this thread and waits for the guest.
    let s = unsafe { &mut *s };
    if s.inside == 0 {
        return Action::Pass;
    }
    let (at, places) = (context.pc(), switch::addresses());
    if (places.start..places.end).contains(&at) {
        // On the way in, after the look at the flag. The registers of the guest are still in memory.
        if fault.kind == Kind::Interrupt && (places.checked..places.gone).contains(&at) {
            context.set_register(0, reason::ATTENTION as u64);
            context.set_pc(places.back);
        }
        return if fault.kind == Kind::Interrupt { Action::Resume } else { Action::Pass };
    }
    // SAFETY: the state belongs to the thread that waits in `run`.
    let cpu = unsafe { &mut *s.cpu };
    for (i, x) in cpu.x[..16].iter_mut().enumerate() {
        *x = context.register(i);
    }
    cpu.pc = at;
    cpu.host_flags = context.flags() as u32;
    let vectors = context.vectors();
    if !vectors.is_null() {
        for (i, v) in cpu.v[..16].iter_mut().enumerate() {
            // SAFETY: the context has 16 registers of 16 bytes.
            *v = unsafe { vectors.add(i).read_unaligned() };
        }
    }
    s.save_extended(context);
    s.is_extended = true;
    let why = match fault.kind {
        Kind::SystemCall => reason::SERVICE,
        Kind::Interrupt => reason::ATTENTION,
        _ => {
            s.fault = Some(*fault);
            reason::FAULT
        }
    };
    context.set_register(0, why as u64);
    context.set_flags(switch::PLAIN_FLAGS);
    context.set_pc(places.back);
    Action::Resume
}
