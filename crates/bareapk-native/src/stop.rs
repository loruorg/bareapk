//! A process that stands still: the host has paused the app, or a signal has stopped a program, for example after Control and
//! Z. Both can be at the same time, and the process goes on when none is left.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Weak};

use bareapk_os::Errno;
use parking_lot::{Condvar, Mutex};

use crate::process::Process;
use crate::signal::{self, Handler, Info, SA_NOCLDSTOP, SIG_DFL, SIG_IGN, SIGCHLD, SIGSTOP, SIGTTOU, bit};
use crate::thread::{Thread, ThreadLink};

/// The reasons to stand still.
const PAUSED: u8 = 1;
const STOPPED: u8 = 2;

/// The signals that stop a process.
const STOPS: u64 = bit(SIGTTOU) * 2 - bit(SIGSTOP);

#[derive(Default)]
pub(crate) struct Stillness {
    reasons: AtomicU8,
    /// Who has it changes the reasons, or the stop signals that wait for a thread.
    guard: Mutex<()>,
    changed: Condvar,
}

impl Stillness {
    fn end(&self, reason: u8) {
        let guard = self.guard.lock();
        self.reasons.fetch_and(!reason, Ordering::SeqCst);
        drop(guard);
        self.changed.notify_all();
    }

    fn wait(&self) {
        let mut guard = self.guard.lock();
        while self.reasons.load(Ordering::SeqCst) != 0 {
            self.changed.wait(&mut guard);
        }
    }
}

impl Process {
    /// Lets no guest code run until [`thaw`](Self::thaw). Threads stop a little later, each at its next jump. One that waits
    /// in a system call stays there.
    pub fn freeze(&self) {
        self.stillness.reasons.fetch_or(PAUSED, Ordering::SeqCst);
        self.threads.lock().values().for_each(|t| t.look_up());
    }

    pub fn thaw(&self) {
        self.stillness.end(PAUSED);
    }

    /// Lets the process go on after a signal has stopped it, and drops the stops that no thread has seen yet.
    pub(crate) fn go_on(&self) {
        let guard = self.stillness.guard.lock();
        self.threads.lock().values().for_each(|link| signal::drop_all(link, STOPS));
        if self.stillness.reasons.fetch_and(!STOPPED, Ordering::SeqCst) & STOPPED != 0 {
            self.tell_parent(None);
        }
        drop(guard);
        self.stillness.changed.notify_all();
    }

    /// A child has ended, has stopped or goes on.
    pub(crate) fn hear_child(self: &Arc<Process>) {
        if self.signals.get(SIGCHLD).is_function() {
            self.signal(Info { signal: SIGCHLD, ..Info::default() });
        }
    }

    /// Ends a stop without a word to the parent, because the process ends.
    pub(crate) fn end_stop(&self) {
        self.stillness.end(STOPPED);
    }

    /// The caller has the guard, so that the parent hears of a stop and of its end in the right order.
    fn tell_parent(&self, signal: Option<i32>) {
        self.os().tell_stop(signal, || {
            let parent = self.parent.get().and_then(Weak::upgrade);
            if let Some(parent) = parent.filter(|p| p.signals.get(SIGCHLD).flags & SA_NOCLDSTOP == 0) {
                parent.hear_child();
            }
        });
    }
}

/// Waits as long as the process of a thread stands still. Others can use its memory in this time.
pub(crate) fn wait(thread: &Thread) {
    let stillness = &thread.process().stillness;
    if stillness.reasons.load(Ordering::Relaxed) != 0 {
        thread.task().away(|| stillness.wait());
    }
}

/// Stops the process when a signal asks for it, and comes back when the process goes on. True when it has stood still.
pub(crate) fn stop(thread: &Thread) -> bool {
    let mut has_stood = false;
    while begin(thread) {
        for (tid, link) in &*thread.process().threads.lock() {
            if *tid != thread.tid() {
                link.look_up();
            }
        }
        wait(thread);
        signal::settle(thread);
        has_stood = true;
    }
    has_stood
}

/// What a program gets that uses its terminal from behind another one: a signal for its group, which stops it. When it does
/// not hear the signal, it may change the terminal, but it reads nothing. Without a shell nobody could bring it to the front.
pub(crate) fn behind(thread: &Thread, signal: i32) -> Result<(), Errno> {
    let process = thread.process();
    if thread.sigmask & bit(signal) != 0 || process.signals.get(signal).function == SIG_IGN {
        return if signal == SIGTTOU { Ok(()) } else { Err(Errno::EIO) };
    }
    if !process.os().has_shell() {
        return Err(Errno::EIO);
    }
    crate::syscall::threads::signal_group(thread, 0, signal)?;
    Err(Errno::EINTR)
}

/// The signals that would stop the process.
pub(crate) fn stopping(thread: &Thread) -> u64 {
    let process = thread.process();
    // A child that has no program yet uses the thread of its parent, and an app has nobody who lets it go on.
    if thread.fork.is_some() || !process.is_program.load(Ordering::Relaxed) {
        return 0;
    }
    let stops = |s: &i32| process.signals.get(*s).function == SIG_DFL;
    (SIGSTOP..=SIGTTOU).filter(stops).fold(0, |set, s| set | bit(s))
}

/// Takes a signal that stops the process now. True when there was one.
fn begin(thread: &Thread) -> bool {
    let (process, link): (_, &Arc<ThreadLink>) = (thread.process(), &thread.link);
    let asked = || link.pending.load(Ordering::SeqCst) & STOPS & !thread.sigmask;
    if asked() == 0 || asked() & stopping(thread) == 0 {
        return false;
    }
    let has_shell = process.os().has_shell();
    let _guard = process.stillness.guard.lock();
    loop {
        let ready = asked() & stopping(thread);
        if ready == 0 {
            return false;
        }
        let signal = ready.trailing_zeros() as i32 + 1;
        signal::take(thread, !bit(signal));
        if process.exit_code().is_none() && (signal == SIGSTOP || has_shell) {
            process.stillness.reasons.fetch_or(STOPPED, Ordering::SeqCst);
            process.tell_parent(Some(signal));
            return true;
        }
    }
}

/// The handler of a signal that ends the wait of a thread, or ends the process. One that stops the process does so here, and
/// then the wait goes on.
pub(crate) fn wakes(thread: &Thread) -> Option<Handler> {
    stop(thread);
    signal::waiting(thread)
}
