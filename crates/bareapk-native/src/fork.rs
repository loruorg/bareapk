//! `fork` and `execve`.
//!
//! A second copy of the memory of a process is not possible inside of one program. Almost every `fork` is followed by an
//! `execve`, so the thread that forks becomes the child until the child starts its program or ends, as with `vfork`. Then the
//! thread goes back to where it was and gets the number of the child. The child has its own kernel from the start, so what it
//! does with its files is its own. What it has written on the stack is taken back, and in a program with one thread all that it
//! has changed in the memory, see [`memory`].

mod memory;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use bareapk_os::abi::{MAP_ANONYMOUS, MAP_PRIVATE};
use bareapk_os::{ChildEnd, Errno, Os, Result, Task, fault};

use memory::Kept;

use crate::cpu::Cpu;
use crate::program::{Call, Kind, Life, Masks, Next, status_of};
use crate::signal::{self, AltStack, Handler};
use crate::thread::{Exit, Thread};
use crate::user;

const CLONE_VM: u64 = 0x100;
const CLONE_SETTLS: u64 = 0x80000;
const CLONE_PARENT_SETTID: u64 = 0x100000;
const CLONE_CHILD_SETTID: u64 = 0x1000000;

/// More of the stack is not copied. The functions between `fork` and `execve` are at its end.
const MOST_STACK: usize = 1 << 20;
/// Longest argument or variable, as in Linux.
const MOST_TEXT: usize = 128 << 10;
/// Most arguments, and most variables.
const MOST_TEXTS: u64 = 1 << 16;
/// The thread waits for its child, so a child that never starts a program cannot go on for ever. Parts of a script take longer.
const PATIENCE: Duration = Duration::from_secs(10);
const PATIENCE_OF_PROGRAM: Duration = Duration::from_secs(600);

/// The time of a thread as its own child.
pub(crate) struct Fork {
    pub os: Arc<Os>,
    pub task: Arc<Task>,
    end: ChildEnd,
    /// The one around it, when the child has forked too.
    outer: Option<Box<Fork>>,
    cpu: Box<Cpu>,
    /// Bytes to put back, with their places.
    memory: Vec<(u64, Vec<u8>)>,
    /// All memory to put back.
    kept: Option<Kept>,
    handlers: [Handler; 65],
    sigmask: u64,
    alt_stack: AltStack,
    clear_tid: u64,
    robust_list: u64,
    is_late: Arc<AtomicBool>,
    /// Ends the watch when it goes away.
    _watch: mpsc::Sender<()>,
}

/// Interrupts a child that takes too long.
fn watch(task: Arc<Task>, is_late: Arc<AtomicBool>, patience: Duration) -> Result<mpsc::Sender<()>> {
    let (tell, told) = mpsc::channel::<()>();
    let work = move || {
        if told.recv_timeout(patience) == Err(mpsc::RecvTimeoutError::Timeout) {
            is_late.store(true, Ordering::SeqCst);
            // Again and again, because a call can wait more than once.
            while told.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Timeout) {
                task.interrupt();
            }
        }
    };
    let thread = std::thread::Builder::new().name("fork".into()).stack_size(64 << 10);
    thread.spawn(work).map_err(|_| Errno::EAGAIN)?;
    Ok(tell)
}

impl Thread {
    /// Goes on as a new process. The caller answers 0 to the guest.
    pub(crate) fn fork(&mut self, flags: u64, stack: u64, places: [u64; 2], tls: u64) -> Result<()> {
        let mut memory = vec![];
        let process = self.process().clone();
        let is_alone = process.is_program.load(Ordering::Relaxed) && process.threads.lock().len() == 1;
        let kept = if is_alone && flags & CLONE_VM == 0 { Kept::new(&process) } else { None };
        let sp = self.abi().sp(&self.cpu) - self.abi().red_zone();
        if flags & CLONE_VM == 0
            && kept.is_none()
            && let Some(area) = self.process().os().memory().area(self.host(sp) as usize)
        {
            let len = (area.end - self.host(sp) as usize).min(MOST_STACK);
            memory.push((sp, user::read_bytes(sp, len)?));
        }
        let [parent_tid, child_tid] = places;
        if flags & CLONE_CHILD_SETTID != 0 {
            memory.push((child_tid, user::read_bytes(child_tid, 4)?));
        }
        let (os, end) = self.os().fork();
        let pid = os.getpid();
        let task = os.main_task();
        let is_late = Arc::new(AtomicBool::new(false));
        let patience = if kept.is_some() { PATIENCE_OF_PROGRAM } else { PATIENCE };
        let watch = match watch(task.clone(), is_late.clone(), patience) {
            Ok(watch) => watch,
            Err(e) => {
                end.withdraw();
                return Err(e);
            }
        };
        // A wrong place for a number changes nothing else, as in Linux.
        if flags & CLONE_PARENT_SETTID != 0 {
            let _ = user::write(parent_tid, pid);
            if kept.is_some() {
                memory.push((parent_tid, pid.to_le_bytes().to_vec()));
            }
        }
        if flags & CLONE_CHILD_SETTID != 0 {
            let _ = user::write(child_tid, pid);
        }
        os.become_main_thread();
        *self.link.forked.lock() = Some(task.clone());
        let fork = Fork {
            task,
            end,
            outer: self.fork.take(),
            cpu: self.cpu.clone(),
            memory,
            kept,
            handlers: self.process().signals.all(),
            sigmask: self.sigmask,
            alt_stack: self.alt_stack,
            clear_tid: std::mem::take(&mut self.clear_tid),
            robust_list: std::mem::take(&mut self.robust_list),
            is_late,
            _watch: watch,
            os,
        };
        self.fork = Some(Box::new(fork));
        if stack != 0 {
            let abi = self.abi();
            abi.set_sp(&mut self.cpu, stack);
        }
        if flags & CLONE_SETTLS != 0 {
            self.cpu.tpidr = tls;
        }
        Ok(())
    }

    /// Is the parent again, with the number of the child as the answer to `fork`.
    fn come_back(&mut self) -> Option<Box<Fork>> {
        let mut fork = self.fork.take()?;
        fork.os.leave_thread();
        self.fork = fork.outer.take();
        *self.link.forked.lock() = self.fork.as_ref().map(|f| f.task.clone());
        if let Some(kept) = fork.kept.take() {
            kept.restore(self.process());
        }
        // The order of the copies, so that the place for a number that lies on the stack is right.
        for (at, bytes) in &fork.memory {
            // The child can have unmapped its stack. Then the parent faults, as after `vfork`.
            let _ = user::write_bytes(*at, bytes);
        }
        self.process().signals.put(fork.handlers);
        (self.sigmask, self.alt_stack) = (fork.sigmask, fork.alt_stack);
        (self.clear_tid, self.robust_list) = (fork.clear_tid, fork.robust_list);
        let attention = self.cpu.attention;
        *self.cpu = *fork.cpu.clone();
        self.cpu.attention = attention;
        self.cpu.x[0] = fork.os.getpid() as u64;
        Some(fork)
    }

    /// True for memory of the parent that the child must leave where it is.
    pub(crate) fn keeps(&self, at: usize, len: usize) -> bool {
        let kept = self.fork.as_ref().and_then(|f| f.kept.as_ref());
        kept.is_some_and(|k| k.has(at, at.saturating_add(len)))
    }

    /// True when the child can put new memory there: it is its own, or that of the parent can come back.
    pub(crate) fn can_replace(&self, at: usize, len: usize, flags: i32) -> bool {
        let kept = self.fork.as_ref().and_then(|f| f.kept.as_ref());
        let is_plain = flags & (MAP_ANONYMOUS | MAP_PRIVATE) == MAP_ANONYMOUS | MAP_PRIVATE;
        kept.is_none_or(|k| {
            let end = at.saturating_add(len);
            !k.has(at, end) || is_plain && k.gives_way(at, end)
        })
    }

    /// True when the child has had its time.
    pub(crate) fn is_late(&self) -> bool {
        self.fork.as_ref().is_some_and(|f| f.is_late.load(Ordering::Relaxed))
    }

    /// What ends a child without a program ends only the child. `None` when the parent goes on.
    pub(crate) fn end_fork(&mut self, exit: Exit) -> Option<Exit> {
        while self.fork.is_some() {
            let is_over = self.process().exit_code().is_some();
            let status = match &exit {
                _ if is_over || self.is_late() => signal::SIGKILL,
                Exit::Process(code) | Exit::Thread(code) => status_of(*code),
                Exit::Signal { number, .. } => *number,
                Exit::Gate(_) => signal::SIGKILL,
            };
            if !is_over && (self.is_late() || matches!(exit, Exit::Gate(_))) {
                self.process().note_missing("fork without a program");
            }
            let fork = self.come_back()?;
            self.os().take_children(&fork.os);
            fork.os.stop_threads();
            // SAFETY: the kernel of a fork has no memory, because the child uses that of its parent.
            unsafe { fork.os.release() };
            fork.end.tell(status);
            if !is_over {
                return None;
            }
        }
        Some(exit)
    }
}

/// The texts of a list that ends with a null.
fn texts(t: &Thread, list: u64) -> Result<Vec<String>> {
    if list == 0 {
        return Ok(vec![]);
    }
    let mut all = vec![];
    for i in 0..MOST_TEXTS {
        match t.read_address(list + i * t.abi().word())? {
            0 => return Ok(all),
            at => all.push(text(t, at)?),
        }
    }
    Err(Errno::E2BIG)
}

fn text(t: &Thread, at: u64) -> Result<String> {
    let bytes = fault::copy_text(t.host(at) as usize, MOST_TEXT)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `execve`. The parent of a fork goes on, and any other process continues as the new program.
pub(crate) fn execute(
    t: &mut Thread,
    path: String,
    arguments: u64,
    environment: u64,
) -> Result<Option<Exit>> {
    let process = t.process().clone();
    let variables = texts(t, environment)?;
    let variables = variables.iter().filter_map(|v| v.split_once('='));
    let mut call = Call {
        path,
        arguments: texts(t, arguments)?,
        environment: variables.map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
    };
    let os = t.os().clone();
    let kind = Kind::of(&os, process.start_options(), &mut call)?;
    let is_program = process.is_program.load(Ordering::Relaxed);
    if t.fork.is_none() && !is_program {
        process.note_missing("execve of the app itself");
        return Err(Errno::EACCES);
    }
    let masks = Masks { blocked: t.sigmask, ignored: process.signals.ignored() };
    let next = os.next_program(call.arguments.clone(), call.environment.clone());
    let next = Next { os: next, call, kind, masks };
    let Some(fork) = t.come_back() else {
        *process.next.lock() = Some(next);
        process.exit(0);
        return Ok(Some(Exit::Process(0)));
    };
    // SAFETY: the kernel of a fork has no memory, because the child uses that of its parent.
    unsafe { fork.os.release() };
    let life = Life {
        next,
        end: fork.end,
        start: process.start_options().clone(),
        parent: t.os().clone(),
        family: Arc::downgrade(&process),
    };
    // Without a thread for it, the child counts as one that was killed at once.
    if let Err(e) = life.begin() {
        process.note_missing(format!("a thread for a program ({e})"));
    }
    Ok(None)
}
