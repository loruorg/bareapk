//! What carries calls between the processes of an app, as the Binder driver of Android does it.
//!
//! It knows no objects. A process gives each object that others can call a number, and another process has a [`Handle`] for it. A
//! message is bytes with a list of the places where objects and open files are. The numbers in it change on the way, so that
//! the receiver finds its own objects, handles and files there.
//!
//! - A call waits for its answer. When the process that works on it calls back, the thread that waits does that work. So locks
//!   of this thread are no problem, and a main thread that waits can be called.
//! - A one-way call does not wait. Those for one object run one after the other, in the order in which they came.
//! - All other calls run on threads that the process starts when all of its threads are busy.

mod state;

use std::any::Any;
use std::cell::RefCell;
use std::ops::ControlFlow;
use std::sync::{Arc, Weak};

use parking_lot::{Mutex, MutexGuard};

use crate::{Fd, Os};
use state::{Hold, Item, Receipt, State, Work};

/// Another process's object, as this process names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Handle(pub u32);

/// The object that [`Binder::become_manager`] has set, by which processes find all others.
pub const MANAGER: Handle = Handle(0);
/// A flag of a call that does not wait for an answer.
pub const ONE_WAY: u32 = 1;

/// Something in a message that is more than bytes. All numbers are those of the process that has the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// An object of the process itself, by the number that it has given.
    Own(u64),
    Handle(Handle),
    /// Belongs to the message: the receiver closes it.
    File(Fd),
}

/// The data of a call, or its answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub bytes: Vec<u8>,
    /// What lies at a place of the bytes, lowest first.
    pub objects: Vec<(usize, Object)>,
}

/// A call from another process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    /// The number of the object.
    pub object: u64,
    pub code: u32,
    pub flags: u32,
    pub data: Message,
    /// The process that calls. 0 for a one-way call, as on Android.
    pub pid: i32,
    pub uid: u32,
}

/// Why a call has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The process with the object is gone, or this one.
    Dead,
    /// The process has no such handle, object or file.
    Unknown,
    /// More than the process that gets it has room for at once.
    TooLarge,
    /// The process has no thread for the call.
    NoThread,
    /// What the object has said in the place of an answer.
    Status(i32),
}

/// The part of a process that knows its objects.
pub trait Side: Send + Sync {
    /// Runs `work` on a new thread of the process. It ends with the process. False when there is no thread.
    fn start_thread(&self, name: &str, work: Box<dyn FnOnce() + Send>) -> bool;

    /// Answers a call, on one of those threads or on one that waits for an answer.
    fn call(&self, call: Incoming) -> Result<Message, i32>;

    /// The answer of a [`call`](Self::call) is with the caller, or nobody gets it. The files in it are still those of this
    /// process, and its objects had to stay until now. Comes once for each answer, on the thread that gave it, and also
    /// after a one-way call.
    fn answered(&self, answer: Message) {
        let _ = answer;
    }

    /// What an object is in the program itself, for one that no process calls. All processes of an app run in one program, so
    /// another one can take it as it is, for example a surface to draw on.
    fn host_object(&self, object: u64) -> Option<Arc<dyn Any + Send + Sync>> {
        let _ = object;
        None
    }

    /// Others have the object from now on, so it must stay. Comes on the thread that sends it.
    fn keep(&self, object: u64);

    /// Nobody has the object any more. One `keep` came before each of these.
    fn release(&self, object: u64);

    /// The process of an object is gone. `cookie` is the one of [`Binder::link_to_death`].
    fn died(&self, cookie: u64);
}

/// What all processes of an app have in common here.
#[derive(Default)]
pub(crate) struct Hub(Mutex<State>);

/// A message that no process has at this moment, for one that may not have begun yet. See [`Binder::pack`].
pub struct Packed {
    hub: Arc<Hub>,
    bytes: Vec<u8>,
    items: Vec<(usize, Item)>,
    /// Empty when somebody has unpacked it.
    hold: Hold,
}

/// One process among those that call each other.
pub struct Binder {
    hub: Arc<Hub>,
    pid: i32,
    uid: u32,
    me: Weak<Binder>,
    os: Weak<Os>,
    side: Arc<dyn Side>,
}

thread_local! {
    /// The calls that this thread works on, the newest last.
    static WORKS_ON: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

impl Os {
    /// Lets the process call others and answer them. Each process does this once. `None` when it has done it, or has ended.
    pub fn open_binder(&self, side: Arc<dyn Side>) -> Option<Arc<Binder>> {
        let mut is_new = false;
        let binder = self.binder.get_or_init(|| {
            is_new = true;
            let binder = Arc::new_cyclic(|me| Binder {
                hub: self.binders.clone(),
                pid: self.identity.pid,
                uid: self.identity.uid,
                me: me.clone(),
                os: self.me.clone(),
                side,
            });
            self.binders.0.lock().add(&binder);
            binder
        });
        if self.has_ended() {
            // `stop_threads` can have come before this one was there.
            binder.end();
            return None;
        }
        is_new.then(|| binder.clone())
    }

    pub fn binder(&self) -> Option<&Arc<Binder>> {
        self.binder.get()
    }
}

impl Hub {
    /// Does something with the state, and then what the state asks for.
    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let result = f(&mut self.0.lock());
        self.follow_up();
        result
    }

    /// Starts threads and closes files for the state. Both can call back, so this happens without the lock.
    fn follow_up(&self) {
        loop {
            let mut state = self.0.lock();
            let (starts, closes) = (std::mem::take(&mut state.starts), std::mem::take(&mut state.closes));
            drop(state);
            if starts.is_empty() && closes.is_empty() {
                return;
            }
            for (os, fd) in closes {
                // The process can have ended, and its files with it.
                let _ = os.close(fd);
            }
            for binder in starts {
                if !binder.start_thread() {
                    self.0.lock().no_thread(binder.pid);
                }
            }
        }
    }
}

impl Drop for Packed {
    fn drop(&mut self) {
        let hold = std::mem::take(&mut self.hold);
        self.hub.with(|state| state.let_go(hold));
    }
}

impl Binder {
    pub fn pid(&self) -> i32 {
        self.pid
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        self.hub.with(f)
    }

    /// Makes a message independent of this process. Its objects stay as long as it is there, and its files stay with the caller:
    /// the message has its own.
    pub fn pack(&self, message: &Message) -> Result<Packed, Failure> {
        let os = self.os().ok_or(Failure::Dead)?;
        let hold = self.with(|state| state.hold(self.pid, message))?;
        hold.fresh.iter().for_each(|object| self.side.keep(*object));
        let mut packed = Packed { hub: self.hub.clone(), bytes: message.bytes.clone(), items: vec![], hold };
        let mut nodes = packed.hold.nodes.clone().into_iter();
        for (at, object) in &message.objects {
            let item = match object {
                Object::File(fd) => Item::File(os.file(*fd).map_err(|_| Failure::Unknown)?),
                // There is a hold for each of the others, in their order.
                _ => Item::Node(nodes.next().ok_or(Failure::Unknown)?),
            };
            packed.items.push((*at, item));
        }
        Ok(packed)
    }

    /// Gives a packed message to this process. Like [`call_then`](Self::call_then), `take` gets it while its objects are sure to
    /// be there.
    pub fn unpack<R>(&self, mut packed: Packed, take: impl FnOnce(Message) -> R) -> Result<R, Failure> {
        let os = self.os().ok_or(Failure::Dead)?;
        let message = Message { bytes: std::mem::take(&mut packed.bytes), objects: vec![] };
        let items = std::mem::take(&mut packed.items);
        let message = self.with(|state| state.unpack(self.pid, &os, message, items))?;
        Ok(take(message))
    }

    /// Keeps the objects of a message while `send` takes it to another process.
    fn with_held<R>(&self, message: &Message, send: impl FnOnce(&mut State) -> R) -> Result<R, Failure> {
        let hold = self.with(|state| state.hold(self.pid, message))?;
        hold.fresh.iter().for_each(|object| self.side.keep(*object));
        Ok(self.with(|state| {
            let result = send(state);
            state.let_go(hold);
            result
        }))
    }

    /// Others find this object at [`MANAGER`]. False when there is one already.
    pub fn become_manager(&self, object: u64) -> bool {
        let message = Message { bytes: vec![], objects: vec![(0, Object::Own(object))] };
        self.with_held(&message, |state| state.set_manager(self.pid, object)) == Ok(true)
    }

    /// Calls an object of another process, and waits for the answer unless `flags` has [`ONE_WAY`]. The files in `data` stay
    /// with the caller, and those in the answer belong to it.
    pub fn call(&self, target: Handle, code: u32, flags: u32, data: &Message) -> Result<Message, Failure> {
        self.call_then(target, code, flags, data, |answer| answer)
    }

    /// The same for a process that looks for its own objects in the answer: nobody takes them away before `take` is done. A
    /// call without an answer gives it an empty one.
    pub fn call_then<R>(
        &self,
        target: Handle,
        code: u32,
        flags: u32,
        data: &Message,
        take: impl FnOnce(Message) -> R,
    ) -> Result<R, Failure> {
        let parent = WORKS_ON.with_borrow(|all| all.last().copied());
        let sent = self.with_held(data, |state| state.send(self, target, code, flags, data, parent))??;
        let Some(id) = sent else { return Ok(take(Message::default())) };
        let mut state = self.hub.0.lock();
        loop {
            match state.next_for(id) {
                ControlFlow::Break((answer, hold)) => {
                    drop(state);
                    let result = answer.map(take);
                    self.with(|state| state.let_go(hold));
                    return result;
                }
                ControlFlow::Continue(Ok(work)) => MutexGuard::unlocked(&mut state, || self.work(work)),
                ControlFlow::Continue(Err(bell)) => bell.wait(&mut state),
            }
        }
    }

    /// The process has one less of a handle. Each message that brings a handle gives one.
    pub fn release(&self, handle: Handle) {
        self.with(|state| state.release(self.pid, handle));
    }

    /// What [`Side::host_object`] of the process with the object says.
    pub fn host_object(&self, handle: Handle) -> Option<Arc<dyn Any + Send + Sync>> {
        let (owner, object) = self.hub.0.lock().owner_of(self.pid, handle)?;
        owner.side.host_object(object)
    }

    /// The process with an object, and the number that the object has there. None when the process has ended.
    pub fn owner(&self, handle: Handle) -> Option<(i32, u64)> {
        let (owner, object) = self.hub.0.lock().owner_of(self.pid, handle)?;
        Some((owner.pid, object))
    }

    /// [`Side::died`] hears `cookie` when the process of an object ends, at once when it has ended already.
    pub fn link_to_death(&self, handle: Handle, cookie: u64) -> Result<(), Failure> {
        self.with(|state| state.link(self.pid, handle, cookie))
    }

    /// Takes a link back. False when there is none, or when it was told already.
    pub fn unlink_to_death(&self, handle: Handle, cookie: u64) -> bool {
        self.hub.0.lock().unlink(self.pid, handle, cookie)
    }

    /// False when the process of the object has ended.
    pub fn is_alive(&self, handle: Handle) -> bool {
        self.hub.0.lock().is_alive(self.pid, handle)
    }

    /// If a one-way call is on its way between any of the processes that call each other, or one of them still works on it. Who has
    /// sent it goes on at once, so nothing else shows that a process has something to do.
    pub fn has_one_way_calls(&self) -> bool {
        self.hub.0.lock().has_one_way()
    }

    /// These objects are gone, and the process goes on. For the others it is as if the process of the objects had ended.
    pub fn end_objects(&self, objects: &[u64]) {
        self.with(|state| state.end_objects(self.pid, objects));
    }

    /// If one-way calls of another process are still on their way to this one, or it works on one. They come also after the end of the
    /// other one.
    pub fn is_called_by(&self, pid: i32) -> bool {
        self.hub.0.lock().is_calling(pid, self.pid)
    }

    /// The process is gone. Whoever waits for it hears that, and so does each thread that waits in it.
    pub(crate) fn end(&self) {
        self.with(|state| state.end(self.pid));
    }

    /// Starts one more thread for calls. The state has counted it already.
    fn start_thread(&self) -> bool {
        let Some(me) = self.me.upgrade() else { return false };
        // A process that has ended needs none.
        let Some(number) = self.hub.0.lock().name_thread(self.pid) else { return true };
        self.side.start_thread(&format!("binder:{}_{number:X}", self.pid), Box::new(move || me.serve()))
    }

    /// Works on calls until the process ends.
    fn serve(&self) {
        let mut state = self.hub.0.lock();
        while let Some(next) = state.next_of(self.pid) {
            match next {
                Ok(work) => MutexGuard::unlocked(&mut state, || self.work(work)),
                Err(bell) => {
                    bell.wait(&mut state);
                    state.is_back(self.pid);
                }
            }
        }
    }

    fn work(&self, work: Work) {
        match work {
            Work::Release(object) => self.side.release(object),
            Work::Died(cookie) => self.side.died(cookie),
            Work::Call(call) => {
                WORKS_ON.with_borrow_mut(|all| all.push(call.receipt.id));
                let mut duty = Duty { binder: self, call: call.receipt, answer: Err(Failure::Dead) };
                duty.answer = self.side.call(call.incoming).map_err(Failure::Status);
            }
        }
    }

    fn os(&self) -> Option<Arc<Os>> {
        self.os.upgrade()
    }
}

/// The caller hears something also when the work on its call ends in a panic.
struct Duty<'a> {
    binder: &'a Binder,
    call: Receipt,
    answer: Result<Message, Failure>,
}

impl Drop for Duty<'_> {
    fn drop(&mut self) {
        let _ = WORKS_ON.with_borrow_mut(Vec::pop);
        let (me, call) = (self.binder, self.call);
        let answer = std::mem::replace(&mut self.answer, Err(Failure::Dead));
        let sent = match &answer {
            Ok(message) => me.with_held(message, |state| state.answer(me.pid, call, Ok(message))),
            Err(e) => Err(*e),
        };
        if let Err(e) = sent {
            me.with(|state| state.answer(me.pid, call, Err(e)));
        }
        if let Ok(message) = answer {
            me.side.answered(message);
        }
    }
}
