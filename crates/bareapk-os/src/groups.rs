//! Groups and sessions of processes. A signal can go to a whole group, and a terminal belongs to a session and sends its
//! signals to one group of it.

use crate::child::{Family, Kid};
use crate::errno::{Errno, Result};
use crate::{Os, tty};

/// Where a process belongs. Both are the number of the process that began them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub group: i32,
    pub session: i32,
}

impl Place {
    /// The processes of an app stay in the group of the one that starts all apps.
    pub fn of_app(parent: i32) -> Place {
        Place { group: parent, session: parent }
    }
}

impl Family {
    /// What `read` says about a process that has not gone.
    fn with<T>(&self, pid: i32, read: impl Fn(&Kid) -> T) -> Option<T> {
        let mut found = None;
        self.each(&mut |kid| {
            if kid.pid == pid {
                found = Some(read(kid));
            }
        });
        found
    }

    /// True for a process that a signal has stopped.
    pub(crate) fn is_still(&self, pid: i32) -> bool {
        self.with(pid, Kid::is_still) == Some(true)
    }

    pub(crate) fn place(&self, pid: i32) -> Option<Place> {
        self.with(pid, |kid| *kid.place.lock())
    }

    fn has_group(&self, group: i32, session: i32) -> bool {
        let mut found = false;
        self.each(&mut |kid| found |= *kid.place.lock() == Place { group, session });
        found
    }

    /// The numbers of the processes in a group.
    fn members(&self, group: i32) -> Vec<i32> {
        let mut all = Vec::new();
        self.each(&mut |kid| {
            if kid.place.lock().group == group {
                all.push(kid.pid);
            }
        });
        all.sort_unstable();
        all
    }

    /// Sends a signal to each process of a group, as a terminal does. `ESRCH` when there is none.
    pub(crate) fn signal_group(&self, group: i32, signal: i32) -> Result<()> {
        let members = self.members(group);
        members.iter().for_each(|pid| self.signal_any(*pid, signal));
        if members.is_empty() { Err(Errno::ESRCH) } else { Ok(()) }
    }
}

impl Os {
    fn number(&self, pid: i32) -> i32 {
        if pid == 0 { self.identity.pid } else { pid }
    }

    /// Where this process belongs.
    pub(crate) fn own_place(&self) -> Place {
        self.family.place(self.identity.pid).unwrap_or(Place::of_app(self.identity.ppid))
    }

    /// The group of a process, and with 0 that of this one.
    pub fn getpgid(&self, pid: i32) -> Result<i32> {
        if self.number(pid) == self.identity.pid {
            return Ok(self.own_place().group);
        }
        self.family.place(pid).map(|place| place.group).ok_or(Errno::ESRCH)
    }

    /// The session of a process, and with 0 that of this one.
    pub fn getsid(&self, pid: i32) -> Result<i32> {
        if self.number(pid) == self.identity.pid {
            return Ok(self.own_place().session);
        }
        self.family.place(pid).map(|place| place.session).ok_or(Errno::ESRCH)
    }

    /// Moves this process or a child of it into a group of its session, or begins one.
    pub fn setpgid(&self, pid: i32, group: i32) -> Result<()> {
        let pid = self.number(pid);
        let group = if group == 0 { pid } else { group };
        if group < 0 {
            return Err(Errno::EINVAL);
        }
        if pid != self.identity.pid && !self.has_child(pid) {
            return Err(Errno::ESRCH);
        }
        let old = self.family.place(pid).ok_or(Errno::ESRCH)?;
        let own = self.own_place().session;
        if old.session == pid || old.session != own || group != pid && !self.family.has_group(group, own) {
            return Err(Errno::EPERM);
        }
        self.family.with(pid, |kid| kid.place.lock().group = group).ok_or(Errno::ESRCH)
    }

    /// Begins a session with one group, and without a terminal. The first process of a group cannot do it.
    pub fn setsid(&self) -> Result<i32> {
        let pid = self.identity.pid;
        if !self.family.members(pid).is_empty() {
            return Err(Errno::EPERM);
        }
        self.family
            .with(pid, |kid| *kid.place.lock() = Place { group: pid, session: pid })
            .ok_or(Errno::EPERM)?;
        Ok(pid)
    }

    /// The other processes of a group, and if this one is in it too. With 0 it is the group of this one.
    pub fn group_members(&self, group: i32) -> (Vec<i32>, bool) {
        let group = if group == 0 { self.own_place().group } else { group };
        let mut all = self.family.members(group);
        let before = all.len();
        all.retain(|pid| *pid != self.identity.pid);
        let has_own = all.len() != before;
        (all, has_own)
    }

    pub(crate) fn terminals(&self) -> &tty::Terminals {
        &self.family.terminals
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use parking_lot::Mutex;

    use super::*;
    use crate::OsConfig;

    #[test]
    fn a_shell_puts_its_commands_into_groups() {
        let app = Os::new(OsConfig::default()).unwrap();
        let parent = app.getppid();
        assert_eq!((app.getpgid(0), app.getsid(0)), (Ok(parent), Ok(parent)));
        let (shell, shell_end) = app.fork();
        let number = shell.getpid();
        assert_eq!((shell.getpgid(0), shell.getsid(number)), (Ok(parent), Ok(parent)));
        assert_eq!((shell.setsid(), shell.getpgid(0), shell.getsid(0)), (Ok(number), Ok(number), Ok(number)));
        assert_eq!(shell.setsid(), Err(Errno::EPERM));
        // The next program of a process keeps them.
        let next = shell.next_program(vec!["sh".into()], vec![]);
        assert_eq!((app.getpgid(number), app.getsid(number)), (Ok(number), Ok(number)));
        let ((first, first_end), (second, second_end)) = (next.fork(), next.fork());
        let (a, b) = (first.getpid(), second.getpid());
        assert_eq!(next.setpgid(a, a), Ok(()));
        assert_eq!(second.setpgid(0, a), Ok(()));
        assert_eq!(next.group_members(a), (vec![a, b], false));
        assert_eq!(first.group_members(0), (vec![b], true));
        // Neither a group of another session, nor the children of others.
        assert_eq!(second.setpgid(0, parent), Err(Errno::EPERM));
        assert_eq!(app.setpgid(a, 0), Err(Errno::ESRCH));
        assert_eq!(next.setpgid(0, 0), Err(Errno::EPERM));
        let heard = Arc::new(Mutex::new(vec![]));
        for (end, name) in [(&first_end, 'a'), (&second_end, 'b'), (&shell_end, 's')] {
            let heard = heard.clone();
            end.on_signal(Box::new(move |signal| heard.lock().push((name, signal))));
        }
        assert_eq!(app.family.signal_group(a, 2), Ok(()));
        assert_eq!(*heard.lock(), [('a', 2), ('b', 2)]);
        first_end.tell(0);
        second_end.tell(0);
        // One that has ended is a member until somebody has waited.
        assert_eq!(next.group_members(a).0, [a, b]);
        while next.wait_child(-1, 0).is_ok() {}
        assert_eq!(app.family.signal_group(a, 2), Err(Errno::ESRCH));
    }
}
