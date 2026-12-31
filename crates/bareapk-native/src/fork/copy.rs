//! `fork` as a second process: the child has a thread of its own, and a memory at the same addresses.

use std::sync::Arc;

use bareapk_os::{Errno, Os, Result};

use super::{CLONE_CHILD_SETTID, CLONE_PARENT_SETTID, CLONE_SETTLS};
use crate::cpu::Cpu;
use crate::program::{First, Life};
use crate::thread::Thread;
use crate::user;

const CLONE_CHILD_CLEARTID: u64 = 0x200000;

impl Thread {
    /// Makes a child, and gives its number. `None` when there is too much memory for a copy.
    pub(super) fn copy(&mut self, flags: u64, stack: u64, places: [u64; 2], tls: u64) -> Result<Option<i32>> {
        let (os, end) = match self.os().copy() {
            Ok(copy) => copy,
            Err(Errno::ENOMEM) => return Ok(None),
            Err(e) => return Err(e),
        };
        let pid = os.getpid();
        // The memory is that of the child now. The parent goes on when it gets its turn.
        let result = match self.child(os, flags, stack, places[1], tls) {
            Ok(child) => {
                let life = Life {
                    first: First::Copy(Box::new(child)),
                    end,
                    start: self.process().start_options().clone(),
                    parent: self.os().clone(),
                    family: Arc::downgrade(self.process()),
                };
                // Without a thread for it, the child counts as one that was killed at once.
                if let Err(e) = life.begin() {
                    self.process().note_missing(format!("a thread for a process ({e})"));
                }
                Ok(Some(pid))
            }
            Err(e) => {
                end.withdraw();
                Err(e)
            }
        };
        self.link.task.begin_turn();
        // A wrong place for a number changes nothing else, as in Linux.
        if result.is_ok() && flags & CLONE_PARENT_SETTID != 0 {
            let _ = user::write(places[0], pid);
        }
        result
    }

    /// The only thread of the child. It goes on where this one is.
    fn child(&mut self, os: Arc<Os>, flags: u64, stack: u64, tid: u64, tls: u64) -> Result<Thread> {
        let (task, pid) = (os.main_task(), os.getpid());
        task.set_name(&self.link.task.name());
        let process = self.process().copy(os)?;
        let mut cpu = Cpu { exclusive_size: 0, attention: 0, ..(*self.cpu).clone() };
        cpu.x[0] = 0;
        if stack != 0 {
            self.abi().set_sp(&mut cpu, stack);
        }
        if flags & CLONE_SETTLS != 0 {
            cpu.tpidr = tls;
        }
        if flags & CLONE_CHILD_SETTID != 0 {
            let _ = user::write(tid, pid);
        }
        let mut child = Thread::new(process, task, cpu);
        (child.sigmask, child.alt_stack) = (self.sigmask, self.alt_stack);
        if flags & CLONE_CHILD_CLEARTID != 0 {
            child.clear_tid = tid;
        }
        if let Some(from) = self.extended().map(|state| state.to_vec())
            && let Some(to) = child.extended()
        {
            to.copy_from_slice(&from);
        }
        Ok(child)
    }
}
