//! Processes that the app starts. Each has a kernel of its own, which shares the files, the network and the properties with
//! that of the app. Descriptors, threads and memory belong to one process.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::errno::{Errno, Result};
use crate::fd::{Fd, Slots};
use crate::fs::MountPoint;
use crate::groups::Place;
use crate::stops::Pause;
use crate::tty::Terminals;
use crate::wait::{Attempt, Task, Tasks, WaitQueue, wait_for};
use crate::{Actor, Identity, Memory, Neighbor, Os, fd, fs, futex, proc};

/// `wait4` comes back at once when no child has ended.
pub const WNOHANG: i32 = 1;
/// `waitid` leaves the child where it is.
pub const WNOWAIT: i32 = 0x0100_0000;

const SIGKILL: i32 = 9;

/// Hears the signals that other processes send to one.
pub type SignalSink = Box<dyn Fn(i32) + Send + Sync>;

/// What a new process begins with.
#[derive(Clone, Debug, Default)]
pub struct Child {
    /// The program and its arguments, as `/proc/self/cmdline` shows them.
    pub command_line: Vec<String>,
    /// All variables.
    pub environment: Vec<(String, String)>,
    /// Guest path of the current folder.
    pub folder: String,
    /// Descriptors of the parent that the child has as 0, 1, 2 and so on.
    pub files: Vec<Fd>,
    /// The user of the process, when it is not that of the parent.
    pub user: Option<Actor>,
    /// A process of the app itself, like its first one. Both have the same parent, so the app does not wait for it.
    pub is_beside: bool,
    /// The process whose group and session it joins, when that is not the parent: a shell that starts its commands through the
    /// app.
    pub joins: Option<i32>,
}

/// Who hears the signals of a process.
enum Ear {
    /// Nobody yet, because the process begins. These have come so far, each once, as a device keeps them.
    Early(Vec<i32>),
    Sink(Arc<SignalSink>),
    /// The process has ended.
    Gone,
}

pub(crate) struct Kid {
    pub pid: i32,
    pub place: Mutex<Place>,
    /// As `wait4` gives it.
    status: Mutex<Option<i32>>,
    ear: Mutex<Ear>,
    pub pause: Mutex<Pause>,
    /// Its parent is gone, so nobody waits for it.
    is_orphan: AtomicBool,
    /// Code of the app has started it, or a program that the app has started. It is none of a tool.
    is_of_app: AtomicBool,
}

/// The processes that one has started and not waited for yet.
#[derive(Default)]
pub(crate) struct Children {
    all: Mutex<Vec<Arc<Kid>>>,
    changed: WaitQueue,
}

impl Children {
    pub fn find(&self, pid: i32) -> Option<Arc<Kid>> {
        self.all.lock().iter().find(|kid| kid.pid == pid).cloned()
    }

    /// Asks about those whose parent is there.
    pub fn any(&self, is_so: impl Fn(&Kid) -> bool) -> bool {
        self.all.lock().iter().any(|kid| !kid.is_orphan.load(Ordering::SeqCst) && is_so(kid))
    }

    /// Wakes the parent, when it waits for one of them.
    pub fn tell(&self) {
        self.changed.notify();
    }
}

/// The duty to tell the parent how a process has ended. One that goes away without a word was killed.
pub struct ChildEnd {
    kid: Arc<Kid>,
    parent: Arc<Children>,
}

/// The processes that belong together: an app, and all programs that came from it.
#[derive(Default)]
pub(crate) struct Family {
    all: Mutex<Vec<(i32, Weak<Os>)>>,
    /// The first process, which no other one waits for, and its user.
    first: OnceLock<(Kid, u32)>,
    pub terminals: Terminals,
}

impl Family {
    /// Adds a process, in the place of the program that it was before.
    fn add(&self, os: &Os) {
        let mut all = self.all.lock();
        all.retain(|(pid, other)| *pid != os.identity.pid && other.strong_count() > 0);
        all.push((os.identity.pid, os.me.clone()));
    }

    /// Those that run, in the order of their numbers.
    pub(crate) fn all(&self) -> Vec<Arc<Os>> {
        let mut all: Vec<Arc<Os>> = self.all.lock().iter().filter_map(|(_, os)| os.upgrade()).collect();
        all.retain(|os| !os.tasks.has_ended());
        all.sort_unstable_by_key(|os| os.identity.pid);
        all
    }

    /// Shows all processes that have not gone to a function.
    pub fn each(&self, see: &mut dyn FnMut(&Kid)) {
        if let Some((first, _)) = self.first.get().filter(|(first, _)| !first.is_deaf()) {
            see(first);
        }
        for os in self.all() {
            os.children.all.lock().iter().filter(|kid| !kid.is_gone()).for_each(|kid| see(kid));
        }
    }

    /// Sends a signal to a process without a question about its user.
    pub fn signal_any(&self, pid: i32, signal: i32) {
        if let Some((first, _)) = self.first.get().filter(|(first, _)| first.pid == pid) {
            return first.signal(signal);
        }
        // Without the lock of the list, because the signal can end the process.
        if let Some(kid) = self.all().iter().find_map(|os| os.children.find(pid)) {
            kid.signal(signal);
        }
    }
}

impl ChildEnd {
    /// Sets who hears the signals for the process, also those that have come before this call.
    pub fn on_signal(&self, sink: SignalSink) {
        self.kid.hear(sink);
    }

    /// Ends the process for its parent, with a status as `wait4` gives it.
    pub fn tell(self, status: i32) {
        self.set(status, || {});
    }

    /// The same, but `send_signal` runs before the parent can see the end. It may not ask about the processes.
    pub fn tell_after(self, status: i32, send_signal: impl FnOnce()) {
        self.set(status, send_signal);
    }

    /// The process never began, so nobody can wait for it.
    pub fn withdraw(self) {
        self.kid.is_orphan.store(true, Ordering::SeqCst);
        self.set(0, || {});
    }

    fn set(&self, status: i32, send_signal: impl FnOnce()) {
        let mut end = self.kid.status.lock();
        end.get_or_insert(status);
        // The parent cannot see the end before the signal is there.
        send_signal();
        drop(end);
        self.kid.close_ear();
        self.parent.changed.notify();
    }
}

impl Drop for ChildEnd {
    fn drop(&mut self) {
        self.set(SIGKILL, || {});
    }
}

/// What two related kernels do not share.
struct Own<'a> {
    identity: Identity,
    tasks: Tasks,
    children: Arc<Children>,
    command_line: Vec<String>,
    environment: Vec<(String, String)>,
    folder: String,
    files: Slots,
    is_child: bool,
    is_copy: bool,
    /// The process that this one is a copy of, and the memory.
    copy_of: Option<(&'a Os, Memory)>,
}

impl Os {
    /// Makes the kernel of a new process. Its first thread calls [`Os::become_main_thread`]. When all its threads have ended,
    /// [`Os::release`] gives back what it still has.
    pub fn child(&self, child: Child) -> Result<(Arc<Os>, ChildEnd)> {
        let files = child.files.iter().map(|fd| self.file(*fd)).collect::<Result<Vec<_>>>()?;
        let (tasks, pid) = self.tasks.beside();
        let ppid = if child.is_beside { self.identity.ppid } else { self.identity.pid };
        let mut identity = Identity { pid, ppid, ..self.identity.clone() };
        if let Some(user) = child.user {
            (identity.uid, identity.gid, identity.groups) = (user.uid, user.gid, user.groups.to_vec());
        }
        let os = self.relative(Own {
            identity,
            tasks,
            children: Arc::default(),
            command_line: child.command_line,
            environment: child.environment,
            folder: child.folder.trim_end_matches('/').to_owned(),
            files: Slots::of(files),
            is_child: !child.is_beside,
            is_copy: false,
            copy_of: None,
        });
        let end = self.add_child(pid);
        end.kid.is_orphan.store(child.is_beside, Ordering::SeqCst);
        if child.is_beside {
            *end.kid.place.lock() = Place::of_app(self.identity.ppid);
            end.kid.is_of_app.store(false, Ordering::SeqCst);
        }
        if let Some(place) = child.joins.and_then(|pid| self.family.place(pid)) {
            *end.kid.place.lock() = place;
        }
        Ok((os, end))
    }

    /// The process that `vfork` makes: a copy of this one with the same open files. It has no memory of its own, because the
    /// calling thread runs it with that of the parent.
    pub fn fork(&self) -> (Arc<Os>, ChildEnd) {
        let (tasks, pid) = self.tasks.beside();
        if let Some(turn) = self.tasks.turn.get() {
            // The thread has the turn of its process, and gives it to others for the child too.
            let _ = tasks.turn.set(turn.clone());
        }
        let has_turn = self.task().has_turn();
        let os = self.relative(self.copied(tasks, pid, None));
        self.pass_program(&os);
        os.main_task().set_turn(has_turn);
        (os, self.add_child(pid))
    }

    /// A child runs the same program until it starts another one.
    fn pass_program(&self, to: &Os) {
        if let Ok(program) = self.readlink("/proc/self/exe") {
            to.set_program(&String::from_utf8_lossy(&program));
        }
    }

    /// The process that `fork` makes: a copy of this one with the same open files, and with the same memory at the same
    /// addresses. The calling thread needs its turn, see [`Os::take_turns`], and after the call the main thread of the copy has
    /// it. `ENOMEM` when there is too much memory for a copy.
    pub fn copy(&self) -> Result<(Arc<Os>, ChildEnd)> {
        let turn = self.tasks.turn.get().ok_or(Errno::ENOSYS)?;
        let (memory, turn) = self.memory.copy(turn)?;
        let (tasks, pid) = self.tasks.beside();
        let _ = tasks.turn.set(turn);
        let os = self.relative(self.copied(tasks, pid, Some((self, memory))));
        os.main_task().set_turn(true);
        self.task().set_turn(false);
        Ok((os, self.add_child(pid)))
    }

    /// Lets the process share its addresses with the copies that [`Os::copy`] makes: from now on its threads call
    /// [`Task::begin_turn`] before they run code of the guest. `neighbor` hears from the copies, and each copy sets its own.
    pub fn take_turns(&self, neighbor: Arc<dyn Neighbor>) {
        let _ = self.tasks.turn.set(self.memory.take_turns(neighbor));
        self.common_futexes.get_or_init(|| Arc::new(futex::Futexes::new()));
    }

    /// The process has ended and has no other threads, so nobody needs what is in its memory. The caller still has the turn.
    pub fn give_up_memory(&self) {
        self.memory.give_up();
    }

    fn copied<'a>(&self, tasks: Tasks, pid: i32, copy_of: Option<(&'a Os, Memory)>) -> Own<'a> {
        Own {
            identity: Identity { pid, ppid: self.identity.pid, ..self.identity.clone() },
            tasks,
            children: Arc::default(),
            command_line: self.command_line.lock().clone(),
            environment: self.environment.clone(),
            folder: self.cwd.lock().clone(),
            files: self.fds.copy(true),
            is_child: true,
            is_copy: copy_of.is_none(),
            copy_of,
        }
    }

    /// The kernel for the next program of this process, as `execve` leaves it.
    pub fn next_program(&self, command_line: Vec<String>, environment: Vec<(String, String)>) -> Arc<Os> {
        for (fd, file) in self.fds.list() {
            if self.cloexec(fd) == Ok(true) {
                self.unlock_closed(&file);
            }
        }
        self.has_next.store(true, Ordering::SeqCst);
        self.relative(Own {
            identity: self.identity.clone(),
            tasks: self.tasks.again(self.identity.pid),
            children: self.children.clone(),
            command_line,
            environment,
            folder: self.cwd.lock().clone(),
            files: self.fds.copy(false),
            is_child: true,
            is_copy: false,
            copy_of: None,
        })
    }

    fn relative(&self, own: Own<'_>) -> Arc<Os> {
        let pid = own.identity.pid;
        let (original, memory) = own.copy_of.unzip();
        let common_futexes = original.map(|os| os.common_futexes.clone()).unwrap_or_default();
        let os = Arc::new_cyclic(|me: &Weak<Os>| Os {
            me: me.clone(),
            is_child: own.is_child,
            is_copy: own.is_copy,
            family: self.family.clone(),
            children: own.children,
            fds: fd::FdTable::new(own.files),
            locks: self.locks.clone(),
            has_next: AtomicBool::new(false),
            behind: crate::behind::Behind::default(),
            fresh: OnceLock::new(),
            limits: Mutex::new(*self.limits.lock()),
            tasks: own.tasks,
            clocks: self.clocks.of_child(),
            mounts: fs::Mounts::default(),
            root_fs: self.root_fs.clone(),
            // The program and its files stay the same in a copy.
            own_fs: original.map_or_else(|| fs::memory::MemoryFs::new(0o755, 0, 0), |os| os.own_fs.clone()),
            proc_fs: proc::proc_fs(pid),
            sys_fs: self.sys_fs.clone(),
            dev_fs: self.dev_fs.clone(),
            cwd: Mutex::new(own.folder),
            umask: AtomicU32::new(self.umask.load(Ordering::Relaxed)),
            memory: memory.unwrap_or_else(|| Memory::new(&self.uname.machine)),
            futexes: futex::Futexes::new(),
            common_futexes,
            file_futexes: self.file_futexes.clone(),
            fifos: self.fifos.clone(),
            binders: self.binders.clone(),
            binder: OnceLock::new(),
            watchers: self.watchers.clone(),
            storage_changes: self.storage_changes.clone(),
            net: self.net.clone(),
            temp_dir: self.temp_dir.clone(),
            boot_id: self.boot_id,
            uname: self.uname.clone(),
            hardware: self.hardware.clone(),
            began: self.began,
            given: Mutex::new(self.given.lock().clone()),
            command_line: Mutex::new(own.command_line),
            auxv: original.map(|os| os.auxv.lock().clone()).unwrap_or_default().into(),
            start_stack: AtomicU64::new(original.map_or(0, |os| os.start_stack.load(Ordering::Relaxed))),
            is_heard: AtomicBool::new(self.is_heard.load(Ordering::Relaxed)),
            crash_log: Mutex::new(None),
            objects: Mutex::new(None),
            environment: own.environment,
            props: self.props.clone(),
            props_file: self.props_file.clone(),
            identity: own.identity,
        });
        let is_own =
            |fs: &Arc<dyn fs::FileSystem>| std::ptr::addr_eq(Arc::as_ptr(fs), Arc::as_ptr(&self.own_fs));
        for point in self.mounts.list().iter().filter(|point| original.is_some() || !is_own(&point.fs)) {
            let fs: Arc<dyn fs::FileSystem> =
                if point.at == "/proc" { os.proc_fs.clone() } else { point.fs.clone() };
            os.mounts.add(MountPoint { fs, ..point.clone() });
        }
        if let Some(original) = original {
            original.pass_program(&os);
        }
        self.family.add(&os);
        os
    }

    /// Notes the first process of a family.
    pub(crate) fn begin_family(&self) {
        let place = Place::of_app(self.identity.ppid);
        let _ = self.family.first.set((Kid::new(self.identity.pid, place), self.identity.uid));
        self.family.add(self);
    }

    /// Sets who hears the signals that others send to the first process of an app, also those that have come before this call.
    /// It is let go when the process [ends](Os::stop_threads). False for a process that another one has started, which has
    /// [`ChildEnd::on_signal`].
    pub fn on_signal(&self, sink: SignalSink) -> bool {
        let first = self.first_kid();
        first.is_some_and(|first| {
            first.hear(sink);
            true
        })
    }

    /// This process, when it is the first one.
    fn first_kid(&self) -> Option<&Kid> {
        self.family.first.get().map(|(first, _)| first).filter(|first| first.pid == self.identity.pid)
    }

    /// The process has ended, and hears nothing any more.
    pub fn end_signals(&self) {
        if let Some(first) = self.first_kid() {
            first.close_ear();
        }
    }

    /// True when the first process of an app has ended for everybody. Its runtime can still serve the other ones.
    pub fn is_over(&self) -> bool {
        self.first_kid().is_some_and(Kid::is_deaf)
    }

    /// The other processes of the family that the caller may see. Android hides those of other users, but not from the command
    /// line.
    pub(crate) fn relatives(&self) -> Vec<Arc<Os>> {
        let uid = self.caller().uid;
        let sees = |os: &Arc<Os>| os.identity.uid == uid || uid == 0 || uid == crate::config::SHELL;
        let mut all = self.family.all();
        all.retain(|os| os.identity.pid != self.identity.pid && !os.is_over() && sees(os));
        all
    }

    fn add_child(&self, pid: i32) -> ChildEnd {
        let kid = Arc::new(Kid::new(pid, self.own_place()));
        kid.is_of_app.store(self.tasks.is_of_app(), Ordering::SeqCst);
        let mut all = self.children.all.lock();
        all.retain(|k| !k.is_gone());
        all.push(kid.clone());
        drop(all);
        ChildEnd { kid, parent: self.children.clone() }
    }

    pub(crate) fn has_child(&self, pid: i32) -> bool {
        self.children.all.lock().iter().any(|kid| kid.pid == pid)
    }

    /// The main thread of a process that [`Os::child`], [`Os::fork`] or [`Os::next_program`] has made.
    pub fn main_task(&self) -> Arc<Task> {
        self.tasks.find(self.identity.pid).unwrap_or_else(|| self.task())
    }

    /// Opens a file of a related process here too, as if this one had got it from its parent.
    pub fn share_file(&self, from: &Os, fd: Fd) -> Result<Fd> {
        self.install(from.file(fd)?, true)
    }

    /// True for a program that the app has started, and false for a process of the app itself.
    pub fn is_child(&self) -> bool {
        self.is_child
    }

    /// `wait4` and `waitid`: waits until a child has ended, and gives its number and its status. `which` is a number, or
    /// something below 1 for all. `None` when `options` has [`WNOHANG`] and none has ended. With
    /// [`WUNTRACED`](crate::WUNTRACED) and [`WCONTINUED`](crate::WCONTINUED), one that stops or goes on counts too.
    pub fn wait_child(&self, which: i32, options: i32) -> Result<Option<(i32, i32)>> {
        wait_for(&self.task(), &[&self.children.changed], None, || {
            let mut all = self.children.all.lock();
            all.retain(|k| !k.is_gone());
            let mut is_there = false;
            let (mut ended, mut paused) = (None, None);
            for (i, kid) in all.iter().enumerate() {
                if kid.is_orphan.load(Ordering::SeqCst) || which > 0 && kid.pid != which {
                    continue;
                }
                is_there = true;
                if let Some(status) = *kid.status.lock() {
                    ended = Some((i, kid.pid, status));
                    break;
                }
                if paused.is_none() && kid.news(options).is_some() {
                    paused = Some(kid.clone());
                }
            }
            if let Some(kid) = paused.filter(|_| ended.is_none()) {
                let status = kid.hear_news(options & WNOWAIT != 0);
                return Attempt::Done(Ok(status.map(|status| (kid.pid, status))));
            }
            match ended {
                Some((i, pid, status)) => {
                    if options & WNOWAIT == 0 {
                        all.remove(i);
                    }
                    Attempt::Done(Ok(Some((pid, status))))
                }
                None if !is_there => Attempt::Done(Err(Errno::ECHILD)),
                None if options & WNOHANG != 0 => Attempt::Done(Ok(None)),
                None => Attempt::Again(None),
            }
        })
    }

    /// Sends a signal to a child, also to one that has ended and that nobody has waited for, or to another process that came from
    /// the same app.
    pub fn signal_child(&self, pid: i32, signal: i32) -> Result<()> {
        let kid_of = |os: &Os| os.children.all.lock().iter().find(|k| k.pid == pid && !k.is_gone()).cloned();
        let of_others = || self.family.all().iter().find_map(|os| kid_of(os));
        if let Some(kid) = kid_of(self).or_else(of_others) {
            kid.signal(signal);
            return Ok(());
        }
        let first = self.family.first.get().filter(|(kid, _)| kid.pid == pid && !kid.is_deaf());
        let (kid, uid) = first.ok_or(Errno::ESRCH)?;
        // Programs of the command line belong to another user.
        let user = self.caller().uid;
        if user != 0 && user != *uid {
            return Err(Errno::EPERM);
        }
        kid.signal(signal);
        Ok(())
    }

    /// The children of a process that ends belong to this one now, which does not wait for them.
    pub fn take_children(&self, of: &Os) {
        let theirs = std::mem::take(&mut *of.children.all.lock());
        let mut all = self.children.all.lock();
        let is_of_app = all.iter().any(|k| k.pid == of.identity.pid && k.is_of_app.load(Ordering::SeqCst));
        for kid in &theirs {
            kid.is_orphan.store(true, Ordering::SeqCst);
            kid.is_of_app.fetch_or(is_of_app, Ordering::SeqCst);
        }
        all.extend(theirs);
        all.retain(|k| !k.is_gone());
    }

    /// Ends the programs that the app has started, with all that those have started, and waits for their end. On a phone they are in
    /// one group with the process of the app, and go with it.
    pub fn kill_programs_of_app(&self, patience: Duration) {
        let of_app = |kid: &&Arc<Kid>| kid.is_of_app.load(Ordering::SeqCst);
        let mut all: Vec<Arc<Kid>> = self.children.all.lock().iter().filter(of_app).cloned().collect();
        let others = self.family.all();
        let mut next = 0;
        while let Some(pid) = all.get(next).map(|kid| kid.pid) {
            if let Some(os) = others.iter().find(|os| os.identity.pid == pid) {
                all.extend(os.children.all.lock().iter().cloned());
            }
            next += 1;
        }
        all.iter().for_each(|kid| kid.signal(SIGKILL));
        let end = Instant::now() + patience;
        while all.iter().any(|kid| kid.status.lock().is_none()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn kill_children(&self) {
        let all = self.children.all.lock().clone();
        all.iter().for_each(|k| k.signal(SIGKILL));
    }

    /// Closes all files and gives back the locks, as the end of each process does. Threads that still end find no file any more.
    pub fn close_files(&self) {
        self.fds.clear();
        if !self.has_next.load(Ordering::SeqCst) {
            self.unlock_process();
        }
    }

    /// Closes all files and leaves all memory where it is, for a thread that did not end and can still use it.
    pub fn keep_memory(&self) {
        self.close_files();
        for area in self.memory.areas() {
            self.memory.forget(area.start, area.end - area.start);
        }
        self.memory.quit();
    }

    /// Closes all files and gives all memory back that no copy of the process has.
    ///
    /// # Safety
    /// All threads of the process have ended, and nobody else uses its memory.
    pub unsafe fn release(&self) {
        self.close_files();
        self.memory.clear();
    }
}

impl Kid {
    fn new(pid: i32, place: Place) -> Kid {
        Kid {
            pid,
            place: Mutex::new(place),
            status: Mutex::new(None),
            ear: Mutex::new(Ear::Early(vec![])),
            pause: Mutex::default(),
            is_orphan: AtomicBool::new(false),
            is_of_app: AtomicBool::new(false),
        }
    }

    fn hear(&self, sink: SignalSink) {
        let sink = Arc::new(sink);
        loop {
            let mut ear = self.ear.lock();
            let early = match &mut *ear {
                Ear::Early(early) if !early.is_empty() => std::mem::take(early),
                Ear::Gone => return,
                _ => {
                    *ear = Ear::Sink(sink);
                    return;
                }
            };
            drop(ear);
            early.into_iter().for_each(|signal| sink(signal));
        }
    }

    /// The process hears nothing any more.
    fn close_ear(&self) {
        let ear = std::mem::replace(&mut *self.ear.lock(), Ear::Gone);
        // It can have the last owner of much.
        drop(ear);
    }

    /// It has ended, and nobody waits to hear that.
    fn is_gone(&self) -> bool {
        self.is_orphan.load(Ordering::SeqCst) && self.status.lock().is_some()
    }

    fn is_deaf(&self) -> bool {
        matches!(*self.ear.lock(), Ear::Gone)
    }

    fn signal(&self, signal: i32) {
        if signal == 0 {
            return;
        }
        let mut ear = self.ear.lock();
        let sink = match &mut *ear {
            Ear::Early(early) => {
                if !early.contains(&signal) {
                    early.push(signal);
                }
                return;
            }
            Ear::Sink(sink) => sink.clone(),
            Ear::Gone => return,
        };
        // The sink can end the process, which takes the sink away.
        drop(ear);
        sink(signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OsConfig;
    use crate::abi::{O_CLOEXEC, O_RDONLY};
    use crate::fs::FileSystem;

    fn app() -> Arc<Os> {
        Os::new(OsConfig::default()).unwrap()
    }

    #[test]
    fn processes_of_an_app_see_each_other() {
        let os = app();
        let start = |os: &Os, name: &str, user| {
            let command_line = vec![name.to_owned(), "x y".to_owned()];
            os.child(Child { command_line, folder: "/".into(), user, ..Child::default() }).unwrap()
        };
        let read = |os: &Os, path: String| {
            let mut text = [0; 8192];
            let fd = os.open(&path, O_RDONLY, 0)?;
            let length = os.read(fd, &mut text)?;
            os.close(fd)?;
            Ok(String::from_utf8_lossy(&text[..length]).into_owned())
        };
        let numbers = |os: &Os| -> Vec<i32> {
            let all = os.proc_fs.open(os, "", O_RDONLY, 0).unwrap().entries().unwrap();
            let mut all: Vec<i32> = all.iter().filter_map(|entry| entry.name.parse().ok()).collect();
            all.sort_unstable();
            all
        };
        let (first, _first_end) = start(&os, "/bin/first", None);
        let (second, second_end) = start(&first, "second", None);
        let shell = Actor { uid: crate::config::SHELL, gid: crate::config::SHELL, groups: &[] };
        let (hidden, _hidden_end) = start(&os, "hidden", Some(shell));
        let (app, a, b, c) = (os.getpid(), first.getpid(), second.getpid(), hidden.getpid());
        assert_eq!((numbers(&os), numbers(&second)), (vec![app, a, b], vec![app, a, b]));
        assert_eq!(numbers(&hidden), [app, a, b, c]);
        assert_eq!(read(&os, format!("/proc/{b}/cmdline")).unwrap(), "second\0x y\0");
        let stat = read(&os, format!("/proc/{b}/stat")).unwrap();
        assert_eq!(stat.rsplit(") ").next().unwrap().split(' ').nth(1), Some(&*a.to_string()));
        assert!(
            read(&first, format!("/proc/{b}/status")).unwrap().contains(&format!("Pid:\t{b}\nPPid:\t{a}\n"))
        );
        assert_eq!(read(&os, format!("/proc/{c}/stat")), Err(Errno::ENOENT));
        // The memory of the app is nobody's business.
        assert!(read(&first, format!("/proc/{b}/maps")).is_ok());
        assert_eq!(read(&first, format!("/proc/{app}/maps")), Err(Errno::EACCES));
        let heard = Arc::new(AtomicU32::new(0));
        let sink = heard.clone();
        second_end.on_signal(Box::new(move |signal| sink.store(signal as u32, Ordering::SeqCst)));
        assert_eq!((os.signal_child(b, 15), os.signal_child(app + 1000, 15)), (Ok(()), Err(Errno::ESRCH)));
        assert_eq!(heard.load(Ordering::SeqCst), 15);
        second.stop_threads();
        assert_eq!(numbers(&os), [app, a]);
        // The next program of a process has the same number.
        let next = first.next_program(vec!["next".into()], vec![]);
        assert_eq!(read(&os, format!("/proc/{a}/cmdline")).unwrap(), "next\0");
        drop(next);
    }

    #[test]
    fn a_child_has_its_own_files_and_number() {
        let os = app();
        let (read, write) = os.pipe2(O_CLOEXEC).unwrap();
        let child = Child { files: vec![read, write], folder: "/".into(), ..Child::default() };
        let (child, end) = os.child(child).unwrap();
        assert_ne!(child.getpid(), os.getpid());
        assert_eq!((child.getppid(), child.getuid()), (os.getpid(), os.getuid()));
        os.close(write).unwrap();
        assert_eq!(child.write(1, b"rose").unwrap(), 4);
        // SAFETY: the process has no memory.
        unsafe { child.release() };
        let mut buffer = [0; 8];
        assert_eq!((os.read(read, &mut buffer), os.read(read, &mut buffer)), (Ok(4), Ok(0)));
        end.tell(3 << 8);
        assert_eq!(os.wait_child(-1, 0), Ok(Some((child.getpid(), 3 << 8))));
        assert_eq!(os.wait_child(-1, 0), Err(Errno::ECHILD));
    }

    #[test]
    fn a_program_after_fork_loses_the_files_that_close() {
        let os = app();
        let (kept, closed) = (os.pipe2(0).unwrap().0, os.pipe2(O_CLOEXEC).unwrap().0);
        let (fork, end) = os.fork();
        assert!(fork.file(kept).is_ok() && fork.file(closed).is_ok());
        let next = fork.next_program(vec!["rose".into()], vec![]);
        assert_eq!((next.getpid(), next.process_name()), (fork.getpid(), "rose".to_owned()));
        assert!(next.file(kept).is_ok() && next.file(closed).is_err());
        assert_eq!(os.wait_child(fork.getpid(), WNOHANG), Ok(None));
        drop(end);
        assert_eq!(os.wait_child(fork.getpid(), WNOHANG | WNOWAIT), Ok(Some((fork.getpid(), SIGKILL))));
        assert_eq!(os.wait_child(fork.getpid(), WNOHANG), Ok(Some((fork.getpid(), SIGKILL))));
    }

    #[test]
    fn programs_go_with_the_app() {
        let os = app();
        let start = |os: &Os| {
            let child = Child { command_line: vec!["a".into()], folder: "/".into(), ..Child::default() };
            let (child, end) = os.child(child).unwrap();
            let end = Arc::new(Mutex::new(Some(end)));
            let to_tell = Arc::downgrade(&end);
            let tell = move |signal| {
                let end = to_tell.upgrade().and_then(|end| end.lock().take());
                end.into_iter().for_each(|end| end.tell(signal));
            };
            end.lock().as_ref().unwrap().on_signal(Box::new(tell));
            (child, end)
        };
        let (_tool, of_tool) = start(&os);
        let of_app = std::thread::scope(|scope| {
            let run = || {
                os.adopt_thread(os.new_thread("app"));
                start(&os)
            };
            scope.spawn(run).join().unwrap()
        });
        let (_grandchild, of_grandchild) = start(&of_app.0);
        let (_orphan, of_orphan) = {
            let (parent, _end) = start(&of_app.0);
            let orphan = start(&parent);
            of_app.0.take_children(&parent);
            orphan
        };
        os.kill_programs_of_app(Duration::from_secs(10));
        let runs = |end: &Arc<Mutex<Option<ChildEnd>>>| end.lock().is_some();
        assert!(runs(&of_tool) && !runs(&of_app.1) && !runs(&of_grandchild) && !runs(&of_orphan));
    }

    #[test]
    fn the_thread_that_made_the_session_is_not_its_main_thread() {
        let os = app();
        assert_eq!(os.gettid(), os.getpid());
        let (tell, told) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel();
        let main = os.clone();
        let thread = std::thread::spawn(move || {
            main.become_main_thread();
            tell.send(main.gettid()).unwrap();
            // It sleeps while this one waits for a child. Each has to hear what is for itself.
            wait.recv().unwrap();
            assert_eq!(main.gettid(), main.getpid());
        });
        assert_eq!(told.recv(), Ok(os.getpid()));
        assert_ne!(os.gettid(), os.getpid());
        assert!(!Arc::ptr_eq(&os.task(), &os.main_task()));
        go.send(()).unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn signals_find_children_until_somebody_has_waited() {
        let os = app();
        let (child, end) = os.fork();
        let heard = Arc::new(Mutex::new(vec![]));
        let to = heard.clone();
        // The app can be faster than the thread of its child.
        os.signal_child(child.getpid(), 0).unwrap();
        os.signal_child(child.getpid(), 10).unwrap();
        end.on_signal(Box::new(move |signal| to.lock().push(signal)));
        os.signal_child(child.getpid(), 15).unwrap();
        os.signal_child(child.getpid(), 0).unwrap();
        // The end of the app ends its children.
        os.end();
        assert_eq!(*heard.lock(), [10, 15, 9]);
        end.tell(9);
        assert_eq!(os.signal_child(child.getpid(), 15), Ok(()));
        assert_eq!(os.signal_child(1, 15), Err(Errno::ESRCH));
    }

    #[test]
    fn a_child_hears_what_came_before_it_listened() {
        let os = app();
        let (child, end) = os.fork();
        for signal in [15, 0, 9, 15] {
            os.signal_child(child.getpid(), signal).unwrap();
        }
        let heard = Arc::new(Mutex::new(vec![]));
        let to = heard.clone();
        end.on_signal(Box::new(move |signal| to.lock().push(signal)));
        os.signal_child(child.getpid(), 2).unwrap();
        assert_eq!(*heard.lock(), [15, 9, 2]);
    }

    #[test]
    fn the_app_does_not_wait_for_its_own_processes() {
        let os = app();
        let beside = Child { folder: "/".into(), is_beside: true, ..Child::default() };
        let (beside, end) = os.child(beside).unwrap();
        assert_eq!((beside.getppid(), beside.is_child()), (os.getppid(), false));
        assert_eq!(os.wait_child(-1, WNOHANG), Err(Errno::ECHILD));
        // Each can stop the other parts of the app, and sees when they are gone.
        assert_eq!(os.signal_child(beside.getpid(), 0), Ok(()));
        end.tell(SIGKILL);
        assert_eq!(os.signal_child(beside.getpid(), 0), Err(Errno::ESRCH));
    }

    #[test]
    fn the_first_process_hears_signals_of_the_others() {
        let os = app();
        let of = |user| os.child(Child { folder: "/".into(), user, ..Child::default() }).unwrap();
        let ((second, _a), (shell, _b), (root, _c)) = (
            of(None),
            of(Some(Actor { uid: crate::config::SHELL, gid: crate::config::SHELL, groups: &[] })),
            of(Some(Actor { uid: 0, gid: 0, groups: &[] })),
        );
        let first = os.getpid();
        // One that comes while the process begins waits for it.
        assert_eq!((second.signal_child(first, 15), second.signal_child(first, 0)), (Ok(()), Ok(())));
        let heard = Arc::new(Mutex::new(vec![]));
        let to = heard.clone();
        assert!(os.on_signal(Box::new(move |signal| to.lock().push(signal))));
        assert_eq!(shell.signal_child(first, 9), Err(Errno::EPERM));
        assert_eq!((root.signal_child(first, 10), second.signal_child(first, 9)), (Ok(()), Ok(())));
        assert_eq!(*heard.lock(), [15, 10, 9]);
        assert!(!second.on_signal(Box::new(|_| panic!("the second process is not the first one"))));
        assert_eq!(second.signal_child(first, 15), Ok(()));
        os.stop_threads();
        assert_eq!(second.signal_child(first, 9), Err(Errno::ESRCH));
        assert_eq!((heard.lock().len(), Arc::strong_count(&heard)), (4, 1));
    }

    #[test]
    fn nobody_waits_for_a_grandchild() {
        let os = app();
        let (child, _end) = os.fork();
        let (_grandchild, late) = child.fork();
        os.take_children(&child);
        assert_eq!(os.wait_child(-1, WNOHANG), Ok(None));
        late.tell(0);
        assert_eq!(os.wait_child(-1, WNOHANG), Ok(None));
        assert_eq!(os.children.all.lock().len(), 1);
    }
}
