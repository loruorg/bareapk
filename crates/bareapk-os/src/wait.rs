//! Waiting: threads of a session, the queues of objects they wait for, and the sleep itself.
//!
//! An object that can become ready owns a [`WaitQueue`]. It changes its state first and calls [`WaitQueue::notify`] after
//! that. A thread that waits enters the queue first and looks at the state after that, so no wake-up is lost.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::errno::{Errno, Result};
use crate::mem::turns::Turn;
use crate::parker::Parker;

/// As many bytes as the name of a thread can have.
pub(crate) const LONGEST_NAME: usize = 15;

/// One thread of a session, as the guest's Linux sees it.
pub struct Task {
    tid: i32,
    name: Mutex<String>,
    parker: Parker,
    interrupted: AtomicBool,
    /// The kernel has ended, so every call that would wait is interrupted.
    over: AtomicBool,
    /// Descriptor that a blocking call of this thread uses now, or -1.
    pub(crate) blocked_fd: std::sync::atomic::AtomicI32,
    pub(crate) nice: std::sync::atomic::AtomicI32,
    pub(crate) started: Instant,
    /// The part of the process in the order of those that share its addresses, when it has one.
    turn: Arc<OnceLock<Turn>>,
    /// The thread uses the memory of the process, which has the turn for that long.
    has_turn: AtomicBool,
    /// Gives up what the thread can make again.
    spare: Mutex<Option<Spare>>,
    /// The thread has worked since it gave that up.
    has_worked: AtomicBool,
    /// It runs code of the app, and is none of the system or of the host.
    is_of_app: AtomicBool,
    /// The thread of the host that this is, see [`host_thread`]. Another one that has it from before must not sleep on it, because a
    /// wake-up reaches only one sleeper.
    owner: AtomicU64,
    /// The thread is one that a phone has too. The others belong to this program, and no list of the guest has them.
    is_listed: AtomicBool,
}

/// Frees memory of a thread that waits for long.
type Spare = Box<dyn Fn() + Send>;

/// A wait for longer than this is a rest.
const LONG: Duration = Duration::from_secs(2);

impl Task {
    fn new(tid: i32, name: String, turn: Arc<OnceLock<Turn>>) -> Task {
        Task {
            tid,
            name: Mutex::new(name),
            parker: Parker::new(),
            interrupted: AtomicBool::new(false),
            over: AtomicBool::new(false),
            blocked_fd: std::sync::atomic::AtomicI32::new(-1),
            nice: std::sync::atomic::AtomicI32::new(0),
            started: Instant::now(),
            turn,
            has_turn: AtomicBool::new(false),
            spare: Mutex::default(),
            has_worked: AtomicBool::new(false),
            is_of_app: AtomicBool::new(false),
            owner: AtomicU64::new(0),
            is_listed: AtomicBool::new(true),
        }
    }

    /// The thread runs code of the app from now on. What it opens then closes [with the app](crate::Os::close_files_of_app).
    pub fn set_of_app(&self) {
        self.is_of_app.store(true, Ordering::Relaxed);
    }

    /// Waits until the memory has the contents of this process. A thread calls this before it runs code of the guest, and
    /// [`end_turn`](Self::end_turn) afterwards. Without [`Os::take_turns`](crate::Os::take_turns) both do nothing.
    pub fn begin_turn(&self) {
        if let Some(turn) = self.turn.get()
            && !self.has_turn.swap(true, Ordering::Relaxed)
        {
            turn.enter();
        }
    }

    pub fn end_turn(&self) {
        if let Some(turn) = self.turn.get()
            && self.has_turn.swap(false, Ordering::Relaxed)
        {
            turn.leave();
        }
    }

    /// Lets another process use the memory when that has waited long enough. A thread calls this often while it runs code of
    /// the guest.
    pub fn give_way(&self) {
        if self.turn.get().is_some_and(|turn| turn.is_wanted()) {
            self.away(|| ());
        }
    }

    /// Does something that can take long and does not touch the memory of the guest.
    pub fn away<R>(&self, work: impl FnOnce() -> R) -> R {
        let had = self.has_turn();
        self.end_turn();
        let result = work();
        if had {
            self.begin_turn();
        }
        result
    }

    pub(crate) fn has_turn(&self) -> bool {
        self.has_turn.load(Ordering::Relaxed)
    }

    /// Notes that a turn which the process has already is, or is not, that of this thread.
    pub(crate) fn set_turn(&self, has_turn: bool) {
        self.has_turn.store(has_turn, Ordering::Relaxed);
    }

    /// The same thread for somebody who works in its place: with its number, and with a sleep of its own.
    pub fn twin(&self) -> Arc<Task> {
        Arc::new(Task::new(self.tid, self.name(), self.turn.clone()))
    }

    pub fn tid(&self) -> i32 {
        self.tid
    }

    pub(crate) fn is_listed(&self) -> bool {
        self.is_listed.load(Ordering::Relaxed)
    }

    /// The name that `/proc/self/task/<tid>/comm` shows. Linux keeps 15 bytes.
    pub fn name(&self) -> String {
        self.name.lock().clone()
    }

    pub fn set_name(&self, name: &str) {
        let mut end = name.len().min(LONGEST_NAME);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        *self.name.lock() = name[..end].to_owned();
    }

    /// The name of a thread of Java. As on a phone, the end of a long one counts when it looks like the name of a package.
    pub fn set_java_name(&self, name: &str) {
        let is_package = name.contains('.') && !name.contains('@');
        self.set_name(if is_package { end_of(name) } else { name });
    }

    /// Ends the blocking call of this thread with `EINTR`, or the next one if it is not in one.
    pub fn interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
        self.parker.unpark();
    }

    /// Takes back an interrupt that no call has seen.
    pub fn clear_interrupt(&self) -> bool {
        self.interrupted.swap(false, Ordering::SeqCst) || self.over.load(Ordering::SeqCst)
    }

    /// Interrupts this call and all that follow.
    fn end(&self) {
        self.over.store(true, Ordering::SeqCst);
        self.parker.unpark();
    }

    pub fn is_interrupted(&self) -> bool {
        self.interrupted.load(Ordering::SeqCst)
    }

    pub(crate) fn unpark(&self) {
        self.parker.unpark();
    }

    /// Sleeps until somebody calls `unpark`, or until `deadline`. May wake for no reason.
    pub(crate) fn park(&self, deadline: Option<Instant>) {
        self.away(|| {
            if !self.has_worked.load(Ordering::Relaxed) {
                return self.parker.park(deadline);
            }
            let long = Instant::now() + LONG;
            if deadline.is_some_and(|deadline| deadline <= long) {
                return self.parker.park(deadline);
            }
            self.parker.park(Some(long));
            if Instant::now() >= long {
                // The caller looks for what it waits for, and sleeps again without this.
                self.rest();
            }
        });
    }

    fn rest(&self) {
        self.has_worked.store(false, Ordering::Relaxed);
        if let Some(give_up) = &*self.spare.lock() {
            give_up();
        }
        bareapk_mem::empty_thread_cache();
        bareapk_mem::trim_stack();
    }

    /// Says how the thread frees memory when it waits for long. The thread itself calls it, from inside of a call that waits.
    pub fn set_spare(&self, give_up: Option<Box<dyn Fn() + Send>>) {
        *self.spare.lock() = give_up;
    }

    /// Notes that the thread has run code of the guest, so its next long wait is a rest again.
    pub fn note_work(&self) {
        self.has_worked.store(true, Ordering::Relaxed);
    }
}

/// The end of a name, as much as a thread can have.
pub(crate) fn end_of(name: &str) -> &str {
    let mut start = name.len().saturating_sub(LONGEST_NAME);
    while !name.is_char_boundary(start) {
        start += 1;
    }
    &name[start..]
}

/// Something that wants to know about readiness changes.
pub(crate) trait Observer: Send + Sync {
    fn wake(&self, key: u64);
}

impl Observer for Task {
    fn wake(&self, _key: u64) {
        self.unpark();
    }
}

struct Entry {
    id: u64,
    key: u64,
    observer: Arc<dyn Observer>,
}

/// The threads and epoll sets that wait for one object.
#[derive(Default)]
pub(crate) struct WaitQueue {
    waiting: AtomicUsize,
    entries: Mutex<Vec<Entry>>,
}

static NEXT_ENTRY: AtomicU64 = AtomicU64::new(1);

impl WaitQueue {
    /// Returns the ID for [`WaitQueue::leave`].
    pub fn enter(&self, observer: Arc<dyn Observer>, key: u64) -> u64 {
        let id = NEXT_ENTRY.fetch_add(1, Ordering::Relaxed);
        let mut entries = self.entries.lock();
        entries.push(Entry { id, key, observer });
        self.waiting.store(entries.len(), Ordering::SeqCst);
        drop(entries);
        fence(Ordering::SeqCst);
        id
    }

    pub fn leave(&self, id: u64) {
        let mut entries = self.entries.lock();
        entries.retain(|e| e.id != id);
        self.waiting.store(entries.len(), Ordering::SeqCst);
    }

    /// Wakes everybody. Call it after the state of the object has changed.
    pub fn notify(&self) {
        fence(Ordering::SeqCst);
        if self.waiting.load(Ordering::SeqCst) == 0 {
            return;
        }
        for e in self.entries.lock().iter() {
            e.observer.wake(e.key);
        }
    }
}

/// Leaves its queues when it goes out of scope.
struct Waiting<'a> {
    entered: Vec<(&'a WaitQueue, u64)>,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        for (queue, id) in &self.entered {
            queue.leave(*id);
        }
    }
}

/// What an attempt says that did not succeed.
pub(crate) enum Attempt<T> {
    Done(Result<T>),
    /// Try again after a wake-up, or at this time without one.
    Again(Option<Instant>),
}

/// Repeats `attempt` until it is done. `Err(ETIMEDOUT)` at the deadline, `Err(EINTR)` after an interrupt.
pub(crate) fn wait_for<T>(
    task: &Arc<Task>,
    queues: &[&WaitQueue],
    deadline: Option<Instant>,
    mut attempt: impl FnMut() -> Attempt<T>,
) -> Result<T> {
    let mut waiting = Waiting { entered: Vec::with_capacity(queues.len()) };
    for queue in queues {
        let id = queue.enter(task.clone(), 0);
        waiting.entered.push((queue, id));
    }
    loop {
        let wake_at = match attempt() {
            Attempt::Done(result) => return result,
            Attempt::Again(at) => at,
        };
        if task.clear_interrupt() {
            return Err(Errno::EINTR);
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(Errno::ETIMEDOUT);
        }
        task.park(match (deadline, wake_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        });
    }
}

/// A deadline for a relative wait. `None` (forever) when the time does not fit.
pub fn deadline_after(wait: Duration) -> Option<Instant> {
    Instant::now().checked_add(wait)
}

/// What a thread is in one session.
struct Role {
    session: u64,
    /// Nobody tells the thread when the session is gone.
    life: Weak<()>,
    task: Arc<Task>,
}

thread_local! {
    static TASKS: RefCell<Vec<Role>> = const { RefCell::new(Vec::new()) };
    static HOST_THREAD: u64 = NEXT_HOST_THREAD.fetch_add(1, Ordering::Relaxed);
}

static NEXT_HOST_THREAD: AtomicU64 = AtomicU64::new(1);

/// A number for the calling thread that no other one has or gets.
fn host_thread() -> u64 {
    HOST_THREAD.with(|number| *number)
}

/// All threads of one session.
pub(crate) struct Tasks {
    session: u64,
    life: Arc<()>,
    /// Processes that belong together count together.
    next_tid: Arc<std::sync::atomic::AtomicI32>,
    all: Mutex<Vec<Arc<Task>>>,
    /// Threads that a phone starts with the process. Each is in `all` too, and the thread of this name becomes it when it comes.
    awaited: Mutex<Vec<(String, Arc<Task>)>>,
    over: AtomicBool,
    pub(crate) turn: Arc<OnceLock<Turn>>,
}

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

impl Tasks {
    /// The first thread that asks for its task gets the ID of the process.
    pub fn new(pid: i32) -> Tasks {
        Tasks {
            session: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            life: Arc::default(),
            next_tid: Arc::new(std::sync::atomic::AtomicI32::new(pid)),
            all: Mutex::default(),
            awaited: Mutex::default(),
            over: AtomicBool::new(false),
            turn: Arc::default(),
        }
    }

    /// The threads of a new process, with the number of its main thread, which is there already.
    pub fn beside(&self) -> (Tasks, i32) {
        let pid = self.next_tid.fetch_add(1, Ordering::Relaxed);
        (self.again(pid), pid)
    }

    /// The same for the next program of a process.
    pub fn again(&self, pid: i32) -> Tasks {
        let turn = Arc::default();
        Tasks {
            session: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            life: Arc::default(),
            next_tid: self.next_tid.clone(),
            all: Mutex::new(vec![Arc::new(Task::new(pid, "main".to_owned(), Arc::clone(&turn)))]),
            awaited: Mutex::default(),
            over: AtomicBool::new(false),
            turn,
        }
    }

    pub fn has_ended(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// If the calling thread runs code of the app. One that the session does not know is a thread of the host.
    pub fn is_of_app(&self) -> bool {
        TASKS.with_borrow(|tasks| {
            let own = tasks.iter().find(|role| role.session == self.session);
            own.is_some_and(|Role { task, .. }| {
                task.is_of_app.load(Ordering::Relaxed) && task.owner.load(Ordering::Relaxed) == host_thread()
            })
        })
    }

    /// The calling thread is no thread of this session any more. The task stays in the list.
    pub fn leave(&self) {
        TASKS.with_borrow_mut(|tasks| tasks.retain(|role| role.session != self.session));
    }

    /// Ends the wait of every thread, and each one that begins later.
    pub fn end(&self) {
        let all = self.all.lock();
        self.over.store(true, Ordering::SeqCst);
        all.iter().for_each(|task| task.end());
    }

    fn role(&self, task: Arc<Task>) -> Role {
        Role { session: self.session, life: Arc::downgrade(&self.life), task }
    }

    /// The task of the calling thread. It is made when the thread first asks, and then no list has it.
    pub fn current(&self) -> Arc<Task> {
        TASKS.with_borrow_mut(|tasks| {
            let own = host_thread();
            if let Some(at) = tasks.iter().position(|role| role.session == self.session) {
                if tasks[at].task.owner.load(Ordering::Relaxed) == own {
                    return tasks[at].task.clone();
                }
                // Another thread is this one now, as the main thread after the one that has made the session.
                tasks.swap_remove(at);
            }
            let name = std::thread::current().name().unwrap_or("Thread").to_owned();
            let task = self.make(&name, false);
            task.owner.store(own, Ordering::Relaxed);
            // A thread of the host can outlive many sessions.
            tasks.retain(|role| role.life.strong_count() > 0);
            tasks.push(self.role(task.clone()));
            task
        })
    }

    /// Makes the task of a thread that does not run yet. The thread itself calls [`Tasks::adopt`].
    pub fn create(&self, name: &str) -> Arc<Task> {
        self.make(name, true)
    }

    /// The same for a thread of this program, which no list has.
    pub fn create_own(&self, name: &str) -> Arc<Task> {
        self.make(name, false)
    }

    /// Lists threads that a phone starts with the process. They wait for ever until one with the same name comes.
    pub fn await_threads<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        for name in names {
            let task = self.create(name);
            self.awaited.lock().push((name.to_owned(), task));
        }
    }

    /// The name of the first thread still to come whose name begins like this.
    pub fn awaited(&self, start: &str) -> Option<String> {
        self.awaited.lock().iter().map(|(name, _)| name).filter(|name| name.starts_with(start)).min().cloned()
    }

    /// The calling thread is one of the app from now on. False when it was one before.
    pub fn enter(&self, name: &str) -> bool {
        let own = self.current();
        if own.is_listed() {
            return false;
        }
        let mut awaited = self.awaited.lock();
        let found = awaited.iter().position(|(other, _)| other == name);
        let task = found.map(|at| awaited.swap_remove(at).1);
        drop(awaited);
        match task {
            Some(task) => self.adopt(task),
            None => {
                own.set_java_name(name);
                own.is_listed.store(true, Ordering::Relaxed);
            }
        }
        true
    }

    fn make(&self, name: &str, is_listed: bool) -> Arc<Task> {
        let tid = self.next_tid.fetch_add(1, Ordering::Relaxed);
        let task = Arc::new(Task::new(tid, String::new(), self.turn.clone()));
        task.set_name(name);
        task.is_listed.store(is_listed, Ordering::Relaxed);
        let mut all = self.all.lock();
        // A thread of this program does not say that it ends.
        all.retain(|task| task.is_listed() || Arc::strong_count(task) > 1);
        if self.over.load(Ordering::SeqCst) {
            task.end();
        }
        all.push(task.clone());
        drop(all);
        task
    }

    pub fn adopt(&self, task: Arc<Task>) {
        task.owner.store(host_thread(), Ordering::Relaxed);
        TASKS.with_borrow_mut(|tasks| {
            tasks.retain(|role| role.session != self.session);
            tasks.push(self.role(task));
        });
    }

    /// The calling thread ends. Its ID is no longer in `/proc/self/task`.
    pub fn exit(&self) {
        let task = TASKS.with_borrow_mut(|tasks| {
            let at = tasks.iter().position(|role| role.session == self.session)?;
            Some(tasks.swap_remove(at).task)
        });
        // It can belong to another thread now.
        if let Some(task) = task.filter(|task| task.owner.load(Ordering::Relaxed) == host_thread()) {
            self.all.lock().retain(|t| t.tid != task.tid);
        }
    }

    pub fn find(&self, tid: i32) -> Option<Arc<Task>> {
        self.all.lock().iter().find(|t| t.tid == tid).cloned()
    }

    /// The threads that the guest sees.
    pub fn list(&self) -> Vec<Arc<Task>> {
        self.all.lock().iter().filter(|task| task.is_listed()).cloned().collect()
    }

    /// Those, and the threads of this program.
    pub fn list_all(&self) -> Vec<Arc<Task>> {
        self.all.lock().clone()
    }

    /// The calling thread has made the session, so it is the main thread.
    pub fn begin(&self) {
        self.current().is_listed.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_forgets_sessions_that_are_gone() {
        for _ in 0..3 {
            Tasks::new(100).current();
        }
        let tasks = Tasks::new(100);
        assert!(Arc::ptr_eq(&tasks.current(), &tasks.current()));
        assert_eq!(TASKS.with_borrow(Vec::len), 1);
    }
}
