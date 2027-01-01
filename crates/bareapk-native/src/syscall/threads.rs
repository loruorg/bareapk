//! Threads, futexes, signals and what belongs to a single thread.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bareapk_os::abi::*;
use bareapk_os::{Errno, Result};

use super::files::{here, not_here};
use super::io::time_limit;
use super::{Answer, Args, ok, x86_64};
use crate::cpu::Cpu;
use crate::signal::{self, AltStack, Handler, Info, UNBLOCKABLE};
use crate::thread::{Exit, Thread};
use crate::{stop, user};

const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x10000;
const CLONE_SETTLS: u64 = 0x80000;
const CLONE_PARENT_SETTID: u64 = 0x100000;
const CLONE_CHILD_CLEARTID: u64 = 0x200000;
const CLONE_CHILD_SETTID: u64 = 0x1000000;

/// Stack of the host for a guest thread. Java code that the thread calls uses it too.
pub(crate) const HOST_STACK: usize = 8 << 20;

fn clone(t: &mut Thread, a: Args) -> Result<Answer> {
    let (flags, stack, parent_tid, tls, child_tid) = (a[0], a[1], a[2], a[3], a[4]);
    if flags & CLONE_THREAD == 0 {
        return Ok(t.fork(flags, stack, [parent_tid, child_tid], tls)?.into());
    }
    if flags & CLONE_VM == 0 {
        return Err(Errno::EINVAL);
    }
    let process = t.process().clone();
    let task = match &t.adopt {
        Some(a) if a.made.is_none() => a.task.clone(),
        _ => process.os().new_thread(&t.link.task.name()),
    };
    let tid = task.tid();
    let mut cpu = Cpu { exclusive_size: 0, attention: 0, ..(*t.cpu).clone() };
    cpu.x[0] = 0;
    if stack != 0 {
        t.abi().set_sp(&mut cpu, stack);
    }
    if flags & CLONE_SETTLS != 0 {
        cpu.tpidr = tls;
    }
    if flags & CLONE_PARENT_SETTID != 0 {
        user::write(parent_tid, tid)?;
    }
    if flags & CLONE_CHILD_SETTID != 0 {
        user::write(child_tid, tid)?;
    }
    let mut child = Thread::new(process, task, cpu);
    child.sigmask = t.sigmask;
    if flags & CLONE_CHILD_CLEARTID != 0 {
        child.clear_tid = child_tid;
    }
    match &mut t.adopt {
        Some(a) if a.made.is_none() => a.made = Some(Box::new(child)),
        _ => {
            let name = format!("guest {tid}");
            let start = std::thread::Builder::new().name(name).stack_size(HOST_STACK);
            let made = t.process().count_thread();
            let run = move || {
                bareapk_mem::with_named_stack(|| run_to_end(child));
                drop(made);
            };
            start.spawn(run).map_err(|_| Errno::EAGAIN)?;
        }
    }
    Ok(tid.into())
}

/// The life of a thread that the guest has made.
fn run_to_end(mut t: Thread) {
    bareapk_os::fault::install();
    let os = t.os().clone();
    os.adopt_thread(t.link.task.clone());
    if let Exit::Signal { number, report } = t.run() {
        os.log_crash(number, &report);
    }
    drop(t);
    os.thread_exit();
}

/// Marks the locks that a dead thread still holds, so that others do not wait for it for ever.
pub fn leave_robust_list(t: &mut Thread) {
    const WAITERS: u32 = 0x8000_0000;
    const OWNER_DIED: u32 = 0x4000_0000;
    let head = std::mem::take(&mut t.robust_list);
    if head == 0 {
        return;
    }
    let tid = t.tid() as u32;
    let release = |lock: u64| -> Result<()> {
        let word: u32 = user::read(lock)?;
        if word & 0x3fff_ffff == tid {
            user::write(lock, word & WAITERS | OWNER_DIED)?;
            if word & WAITERS != 0 {
                t.process().os().futex_wake(t.host(lock) as usize, 1, u32::MAX)?;
            }
        }
        Ok(())
    };
    // The distance has a sign.
    let wide = t.abi().is_wide();
    let add = |at: u64, by: u64| {
        if wide { at.wrapping_add(by) } else { (at as u32).wrapping_add(by as u32) as u64 }
    };
    let walk = || -> Result<()> {
        let word = t.abi().word();
        let part = |i: u64| t.read_address(head + word * i);
        let (first, offset, waiting) = (part(0)?, part(1)?, part(2)?);
        let mut at = first;
        for _ in 0..2048 {
            if at & !1 == head {
                break;
            }
            let next = t.read_address(at & !1)?;
            if at != waiting {
                release(add(at & !1, offset))?;
            }
            at = next;
        }
        if waiting != 0 { release(add(waiting & !1, offset)) } else { Ok(()) }
    };
    // A damaged list ends the walk, as in the kernel.
    let _ = walk();
}

fn futex(t: &Thread, a: Args) -> Result<Answer> {
    // Who waits for a word shares the memory.
    let os = t.process().os();
    let addr = t.host(a[0]) as usize;
    let operation = a[1] as i32;
    let (value, value2, bits) = (a[2] as u32, a[3], a[5] as u32);
    let command = operation & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME);
    let clock = if operation & FUTEX_CLOCK_REALTIME != 0 { CLOCK_REALTIME } else { CLOCK_MONOTONIC };
    let check = |at: u64| if at % 4 != 0 { Err(Errno::EINVAL) } else { user::read::<u32>(at).map(drop) };
    let absolute = |clock: i32| -> Result<Option<Instant>> {
        if a[3] == 0 {
            return Ok(None);
        }
        let [sec, nsec]: [i64; 2] = t.longs(a[3])?;
        if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
            return Err(Errno::EINVAL);
        }
        let left = sec.saturating_mul(1_000_000_000).saturating_add(nsec) - os.clock_gettime(clock)?;
        Ok(Instant::now().checked_add(Duration::from_nanos(left.max(0) as u64)))
    };
    // SAFETY: the word was read a moment ago, so it is mapped. A guest that unmaps it during the call gets a fault that ends
    // the session, which cannot happen to a program that uses its own locks.
    unsafe {
        match command {
            FUTEX_WAIT => {
                check(a[0])?;
                let deadline = time_limit(t, a[3])?.and_then(|d| Instant::now().checked_add(d));
                ok(os.futex_wait(addr, value, deadline, u32::MAX))
            }
            FUTEX_WAIT_BITSET => {
                check(a[0])?;
                ok(os.futex_wait(addr, value, absolute(clock)?, bits))
            }
            FUTEX_WAKE => ok(os.futex_wake(addr, value as i32 as usize, u32::MAX)),
            FUTEX_WAKE_BITSET => ok(os.futex_wake(addr, value as i32 as usize, bits)),
            FUTEX_REQUEUE | FUTEX_CMP_REQUEUE => {
                check(a[0])?;
                let expected = (command == FUTEX_CMP_REQUEUE).then_some(bits);
                ok(os.futex_requeue(
                    addr,
                    t.host(a[4]) as usize,
                    value as i32 as usize,
                    value2 as i32 as usize,
                    expected,
                ))
            }
            FUTEX_WAKE_OP => {
                check(a[4])?;
                ok(os.futex_wake_op(addr, t.host(a[4]) as usize, value as usize, value2 as usize, bits))
            }
            FUTEX_LOCK_PI => {
                check(a[0])?;
                ok(os.futex_lock_pi(addr, absolute(CLOCK_REALTIME)?, false))
            }
            FUTEX_LOCK_PI2 => {
                check(a[0])?;
                ok(os.futex_lock_pi(addr, absolute(clock)?, false))
            }
            FUTEX_TRYLOCK_PI => {
                check(a[0])?;
                ok(os.futex_lock_pi(addr, None, true))
            }
            FUTEX_UNLOCK_PI => {
                check(a[0])?;
                ok(os.futex_unlock_pi(addr))
            }
            _ => Err(Errno::ENOSYS),
        }
    }
}

fn valid(signal: i32) -> Result<i32> {
    if (0..=64).contains(&signal) { Ok(signal) } else { Err(Errno::EINVAL) }
}

/// `rt_sigaction`: function, flags, restorer and mask. Returns those from before.
pub(super) fn set_handler(t: &Thread, signal: i32, new: Option<[u64; 4]>) -> Result<Handler> {
    let signal = valid(signal)?;
    if signal == 0 || UNBLOCKABLE >> (signal - 1) & 1 != 0 && new.is_some() {
        return Err(Errno::EINVAL);
    }
    let signals = &t.process().signals;
    Ok(match new {
        // The linker's reporter of crashes needs a second process. The report comes from this program, which sees the signal
        // when no handler of the app takes it.
        Some([function, ..]) if t.process().is_in_linker(t.host(function)) => signals.get(signal),
        Some([function, flags, restorer, mask]) => {
            signals.set(signal, Handler { function, flags, restorer, mask })
        }
        None => signals.get(signal),
    })
}

/// The end of a handler. `full` tells whether the frame has the details of the signal, as all new ones do.
pub(super) fn leave_handler(t: &mut Thread, full: bool) -> Result<Answer> {
    if signal::end_handler(t, full).is_ok() {
        return Ok(Answer::Done);
    }
    if t.fork.is_none() {
        let _ = t.process().died_of.set(signal::SIGSEGV);
        t.process().exit(128 + signal::SIGSEGV);
    }
    let info = Info { signal: signal::SIGSEGV, ..Info::default() };
    let report = signal::report(t, &info).into();
    Ok(Answer::Exit(Exit::Signal { number: signal::SIGSEGV, report }))
}

/// Sends a signal to a thread, or to the process when `tid` is 0.
fn kill(t: &Thread, tid: i32, signal: i32) -> Result<Answer> {
    let id = t.os().identity();
    let address = id.pid as u32 as u64 | (id.uid as u64) << 32;
    let code = if tid == 0 { 0 } else { -6 };
    post(t, tid, Info { signal, code, address, value: 0 })
}

/// Sends a signal to all processes of a group. 0 is the own group.
pub(crate) fn signal_group(t: &Thread, group: i32, signal: i32) -> Result<()> {
    let os = t.os();
    let (others, has_own) = os.group_members(group);
    if others.is_empty() && !has_own {
        return Err(Errno::ESRCH);
    }
    for pid in others {
        // One that has ended meanwhile does not hold up the others.
        let _ = os.signal_child(pid, signal);
    }
    if has_own { kill(t, 0, signal).map(drop) } else { Ok(()) }
}

fn post(t: &Thread, tid: i32, info: Info) -> Result<Answer> {
    valid(info.signal)?;
    let id = t.os().identity();
    if t.fork.is_some() && (tid == 0 || tid == t.tid()) {
        signal::send(t.process(), &t.link, info);
        return Ok(0u64.into());
    }
    let threads = t.process().threads.lock();
    let link = if tid == 0 {
        // The first thread takes a signal for the whole process, unless this one is as good.
        threads.get(&id.pid).or_else(|| threads.get(&t.tid())).or_else(|| threads.values().next())
    } else {
        threads.get(&tid)
    };
    let link = link.ok_or(Errno::ESRCH)?.clone();
    drop(threads);
    signal::send(t.process(), &link, info);
    Ok(0u64.into())
}

pub(super) fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let os = t.os().clone();
    let i = |n: usize| a[n] as i32;
    let mut run = || -> Result<Answer> {
        match number {
            93 => {
                if t.fork.is_none() {
                    t.finish();
                }
                Ok(Answer::Exit(Exit::Thread(i(0))))
            }
            94 => {
                if t.fork.is_none() {
                    t.process().exit(i(0) & 0xff);
                }
                Ok(Answer::Exit(Exit::Process(i(0) & 0xff)))
            }
            96 => {
                t.clear_tid = a[0];
                Ok(t.tid().into())
            }
            98 => futex(t, a),
            99 => {
                t.robust_list = a[0];
                Ok(0u64.into())
            }
            100 => {
                t.write_address(a[1], t.robust_list)?;
                ok(t.write_address(a[2], 3 * t.abi().word()))
            }
            124 => {
                std::thread::yield_now();
                Ok(0u64.into())
            }
            129 => {
                let (pid, signal) = (i(0), valid(i(1))?);
                if pid == os.getpid() {
                    return kill(t, 0, signal);
                }
                if pid > 0 {
                    return ok(os.signal_child(pid, signal));
                }
                // Nobody here may send something to all processes of the device.
                if pid == -1 { Err(Errno::ESRCH) } else { ok(signal_group(t, -pid, signal)) }
            }
            130 => kill(t, i(0), i(1)),
            131 => {
                if i(0) != os.getpid() {
                    return Err(Errno::ESRCH);
                }
                kill(t, i(1), i(2))
            }
            138 | 240 => {
                let (tid, signal, info) = if number == 138 { (0, i(1), a[2]) } else { (i(1), i(2), a[3]) };
                // Whoever sends a fault on wants its address to arrive too.
                let code: i32 = user::read(info + 8)?;
                let [address, value]: [u64; 2] = user::read(info + 16)?;
                post(t, tid, Info { signal, code, address, value })
            }
            132 => {
                let old = t.alt_stack;
                let sp = t.abi().sp(&t.cpu);
                let on = old.size != 0 && sp > old.start && sp <= old.start + old.size;
                if a[0] != 0 {
                    let word = t.abi().word();
                    let (start, size) = (t.read_address(a[0])?, t.read_address(a[0] + 2 * word)?);
                    let flags: i32 = user::read(a[0] + word)?;
                    if on {
                        return Err(Errno::EPERM);
                    }
                    t.alt_stack = match flags & 3 {
                        2 => AltStack::default(),
                        _ if size < 2048 => return Err(Errno::ENOMEM),
                        _ => AltStack { start, size },
                    };
                }
                if a[1] != 0 {
                    let state = if old.size == 0 { 2 } else { on as u64 };
                    t.put_longs(a[1], [old.start as i64, state as i64, old.size as i64])?;
                }
                Ok(0u64.into())
            }
            133 => {
                let new: u64 = user::read(a[0])?;
                t.saved_mask = Some(std::mem::replace(&mut t.sigmask, new & !UNBLOCKABLE));
                while stop::wakes(t).is_none() && t.process().exit_code().is_none() && !t.is_late() {
                    // Only a signal ends this, or the time of a child without a program.
                    let _ = os.sleep_until(Instant::now() + Duration::from_secs(3600));
                }
                Err(Errno::EINTR)
            }
            134 => {
                let new: Option<[u64; 4]> = if a[1] == 0 { None } else { Some(user::read(a[1])?) };
                let old = set_handler(t, i(0), new)?;
                if a[2] != 0 {
                    user::write(a[2], [old.function, old.flags, old.restorer, old.mask])?;
                }
                Ok(0u64.into())
            }
            135 => {
                let old = t.sigmask;
                if a[1] != 0 {
                    let set = user::read::<u64>(a[1])? & !UNBLOCKABLE;
                    t.sigmask = match i(0) {
                        0 => old | set,
                        1 => old & !set,
                        2 => set,
                        _ => return Err(Errno::EINVAL),
                    };
                }
                if a[2] != 0 {
                    user::write(a[2], old)?;
                }
                Ok(0u64.into())
            }
            136 => ok(user::write(a[0], t.link.pending.load(Ordering::Acquire))),
            137 => {
                let set: u64 = user::read(a[0])?;
                let limit = time_limit(t, a[2])?.and_then(|d| Instant::now().checked_add(d));
                loop {
                    if let Some(info) = signal::take(t, !set) {
                        if a[1] != 0 {
                            let mut b = [0u32; 32];
                            (b[0], b[2]) = (info.signal as u32, info.code as u32);
                            // With 64 bits, there is a gap before the two addresses.
                            let at = if t.abi().is_wide() { 4 } else { 3 };
                            (b[at], b[at + 1]) = (info.address as u32, (info.address >> 32) as u32);
                            (b[at + 2], b[at + 3]) = (info.value as u32, (info.value >> 32) as u32);
                            user::write(a[1], b)?;
                        }
                        return Ok(info.signal.into());
                    }
                    if limit.is_some_and(|l| Instant::now() >= l) {
                        return Err(Errno::EAGAIN);
                    }
                    if stop::wakes(t).is_some() || t.process().exit_code().is_some() {
                        return Err(Errno::EINTR);
                    }
                    let _ =
                        os.sleep_until(limit.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600)));
                }
            }
            139 => leave_handler(t, true),
            178 => Ok(t.tid().into()),
            220 => clone(t, a),
            x86_64::FORK | x86_64::VFORK => {
                let flags = if number == x86_64::VFORK { CLONE_VM } else { 0 };
                Ok(t.fork(flags, 0, [0; 2], 0)?.into())
            }
            x86_64::PAUSE => {
                while stop::wakes(t).is_none() && t.process().exit_code().is_none() {
                    let _ = os.sleep_until(Instant::now() + Duration::from_secs(3600));
                }
                Err(Errno::EINTR)
            }
            293 => Err(Errno::ENOSYS),
            _ => not_here(),
        }
    };
    here(run())
}
