//! Who has which object, what is on its way, and which threads there are. One lock guards all of it, and nobody is called while
//! it is held.

use std::collections::{BTreeMap, VecDeque};
use std::ops::ControlFlow;
use std::sync::{Arc, Weak};

use parking_lot::Condvar;

use super::{Binder, Failure, Handle, Incoming, MANAGER, Message, ONE_WAY, Object};
use crate::file::OpenFile;
use crate::{Fd, Os};

/// Most threads of a process for calls, with the main thread of an app beside them.
const MOST_THREADS: usize = 15;
/// Bytes that a process can have in calls at once, and half of it for one-way calls. An app that asks for too much gets
/// `TransactionTooLargeException`.
const ROOM: usize = (1 << 20) - (8 << 10);

pub(super) struct Call {
    pub receipt: Receipt,
    pub incoming: Incoming,
}

/// What the end of a call needs.
#[derive(Clone, Copy)]
pub(super) struct Receipt {
    pub id: u64,
    size: usize,
    is_one_way: bool,
}

/// What a thread of a process has to do.
pub(super) enum Work {
    Call(Call),
    Release(u64),
    Died(u64),
}

/// An object of a process that others have.
struct Node {
    /// `None` when the process has ended.
    owner: Option<i32>,
    object: u64,
    /// Processes that have it, and calls and messages on their way.
    count: usize,
    /// A one-way call runs, and these wait for its end.
    is_busy: bool,
    waiting: VecDeque<Work>,
}

/// The handle of a process.
struct Held {
    node: u64,
    /// The messages that have brought it.
    count: usize,
    links: Vec<u64>,
}

struct Process {
    binder: Weak<Binder>,
    handles: BTreeMap<u32, Held>,
    /// The nodes of its own objects.
    own: BTreeMap<u64, u64>,
    work: VecDeque<Work>,
    bell: Arc<Condvar>,
    threads: usize,
    /// Those that wait for work.
    idle: usize,
    names: usize,
    used: usize,
    used_one_way: usize,
}

/// A call on its way.
struct Flight {
    /// Who waits for the answer. `None` for a one-way call.
    from: Option<i32>,
    sender: i32,
    to: i32,
    node: u64,
    /// The call that the calling thread worked on.
    parent: Option<u64>,
    /// Calls back, for the thread that waits.
    work: VecDeque<Work>,
    answer: Option<Result<Message, Failure>>,
    /// Objects that the data brings back to their own process, until the work is done. And those in the answer.
    brought: Hold,
    brought_back: Hold,
    bell: Arc<Condvar>,
}

/// What a message needs while it is on its way.
#[derive(Default)]
pub(super) struct Hold {
    pub nodes: Vec<u64>,
    /// Objects that nobody else had before.
    pub fresh: Vec<u64>,
}

/// Something in a message that no process has.
pub(super) enum Item {
    Node(u64),
    File(Arc<OpenFile>),
}

/// The answer for a thread that waits, and the objects of its own process in it.
pub(super) type Answer = (Result<Message, Failure>, Hold);

#[derive(Default)]
pub(super) struct State {
    processes: BTreeMap<i32, Process>,
    nodes: BTreeMap<u64, Node>,
    flights: BTreeMap<u64, Flight>,
    last: u64,
    manager: Option<u64>,
    /// Processes that need one more thread, for the caller to start without the lock.
    pub starts: Vec<Arc<Binder>>,
    /// Files that did not arrive, for the caller to close.
    pub closes: Vec<(Arc<Os>, Fd)>,
}

impl State {
    fn number(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    pub fn add(&mut self, binder: &Arc<Binder>) {
        let process = Process {
            binder: Arc::downgrade(binder),
            handles: BTreeMap::new(),
            own: BTreeMap::new(),
            work: VecDeque::new(),
            bell: Arc::default(),
            threads: 0,
            idle: 0,
            names: 0,
            used: 0,
            used_one_way: 0,
        };
        self.processes.insert(binder.pid, process);
    }

    /// Gives a process work, and asks for a thread when all are busy.
    fn push(&mut self, to: i32, work: Work) {
        let Some(process) = self.processes.get_mut(&to) else { return };
        process.work.push_back(work);
        if process.work.len() > process.idle
            && process.threads < MOST_THREADS
            && let Some(binder) = process.binder.upgrade()
        {
            process.threads += 1;
            self.starts.push(binder);
        }
        process.bell.notify_one();
    }

    fn node_of(&self, pid: i32, handle: Handle) -> Result<u64, Failure> {
        let process = self.processes.get(&pid).ok_or(Failure::Dead)?;
        if handle == MANAGER {
            return self.manager.ok_or(Failure::Dead);
        }
        process.handles.get(&handle.0).map(|held| held.node).ok_or(Failure::Unknown)
    }

    /// One process, call or message less has the node.
    fn drop_node(&mut self, id: u64) {
        let Some(node) = self.nodes.get_mut(&id) else { return };
        node.count -= 1;
        if node.count > 0 {
            return;
        }
        let (owner, object) = (node.owner, node.object);
        self.nodes.remove(&id);
        if let Some(owner) = owner {
            if let Some(process) = self.processes.get_mut(&owner) {
                process.own.remove(&object);
            }
            self.push(owner, Work::Release(object));
        }
    }

    /// Keeps the objects of a message where they are until [`let_go`](Self::let_go).
    pub fn hold(&mut self, pid: i32, message: &Message) -> Result<Hold, Failure> {
        let mut hold = Hold::default();
        for (_, object) in &message.objects {
            let node = match object {
                Object::Own(object) => self.own_node(pid, *object, &mut hold.fresh),
                Object::Handle(handle) => self.node_of(pid, *handle),
                Object::File(_) => continue,
            };
            match node {
                Ok(node) => {
                    self.nodes.entry(node).and_modify(|node| node.count += 1);
                    hold.nodes.push(node);
                }
                Err(e) => {
                    // The process has not heard of a new object yet, and it does not hear of its end.
                    for object in &hold.fresh {
                        self.forget_own(pid, *object);
                    }
                    self.let_go(hold);
                    return Err(e);
                }
            }
        }
        Ok(hold)
    }

    fn own_node(&mut self, pid: i32, object: u64, fresh: &mut Vec<u64>) -> Result<u64, Failure> {
        let id = self.number();
        let process = self.processes.get_mut(&pid).ok_or(Failure::Dead)?;
        if let Some(node) = process.own.get(&object) {
            return Ok(*node);
        }
        process.own.insert(object, id);
        let node = Node { owner: Some(pid), object, count: 0, is_busy: false, waiting: VecDeque::new() };
        self.nodes.insert(id, node);
        fresh.push(object);
        Ok(id)
    }

    fn forget_own(&mut self, pid: i32, object: u64) {
        let process = self.processes.get_mut(&pid);
        if let Some(id) = process.and_then(|process| process.own.remove(&object)) {
            self.nodes.entry(id).and_modify(|node| node.owner = None);
        }
    }

    pub fn let_go(&mut self, hold: Hold) {
        hold.nodes.into_iter().for_each(|node| self.drop_node(node));
    }

    /// The handle of a process for a node, with one message more that has brought it.
    fn give_handle(&mut self, to: i32, node: u64) -> Result<Handle, Failure> {
        if self.manager == Some(node) {
            return Ok(MANAGER);
        }
        let process = self.processes.get_mut(&to).ok_or(Failure::Dead)?;
        if let Some((number, held)) = process.handles.iter_mut().find(|(_, held)| held.node == node) {
            held.count += 1;
            return Ok(Handle(*number));
        }
        // The lowest free number, as on Android.
        let taken = process.handles.keys().zip(1..).take_while(|(number, n)| **number == *n).count();
        let number = taken as u32 + 1;
        process.handles.insert(number, Held { node, count: 1, links: vec![] });
        self.nodes.entry(node).and_modify(|node| node.count += 1);
        Ok(Handle(number))
    }

    /// Makes a message one of another process. The objects are held. Those that belong to the other process get a hold more,
    /// which lasts until it has read the message, because the sender can forget them before.
    fn carry(&mut self, from: i32, to: i32, message: &Message) -> Result<(Message, Hold), Failure> {
        let mut brought = Hold::default();
        let os = |state: &State, pid: i32| {
            let binder = state.processes.get(&pid).and_then(|process| process.binder.upgrade());
            binder.and_then(|binder| binder.os()).ok_or(Failure::Dead)
        };
        let mut arrived = Message { bytes: message.bytes.clone(), objects: vec![] };
        for (at, object) in &message.objects {
            let node = match object {
                Object::Own(object) => {
                    let process = self.processes.get(&from).ok_or(Failure::Dead);
                    process.and_then(|process| process.own.get(object).copied().ok_or(Failure::Unknown))
                }
                Object::Handle(handle) => self.node_of(from, *handle),
                Object::File(fd) => {
                    let shared = os(self, from).and_then(|from| {
                        let to = os(self, to)?;
                        to.share_file(&from, *fd).map_err(|_| Failure::Unknown)
                    });
                    match shared {
                        Ok(fd) => {
                            arrived.objects.push((*at, Object::File(fd)));
                            continue;
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            let object = node.and_then(|id| match self.nodes.get_mut(&id) {
                Some(node) if node.owner == Some(to) => {
                    node.count += 1;
                    brought.nodes.push(id);
                    Ok(Object::Own(node.object))
                }
                Some(_) => self.give_handle(to, id).map(Object::Handle),
                None => Err(Failure::Unknown),
            });
            match object {
                Ok(object) => arrived.objects.push((*at, object)),
                Err(e) => {
                    self.take_back(to, arrived);
                    self.let_go(brought);
                    return Err(e);
                }
            }
        }
        Ok((arrived, brought))
    }

    /// Gives a process what is in a packed message, whose objects are held.
    pub fn unpack(
        &mut self,
        to: i32,
        os: &Os,
        mut message: Message,
        items: Vec<(usize, Item)>,
    ) -> Result<Message, Failure> {
        for (at, item) in items {
            let object = match item {
                Item::File(file) => os.install(file, true).map(Object::File).map_err(|_| Failure::TooLarge),
                Item::Node(id) => match self.nodes.get(&id) {
                    Some(node) if node.owner == Some(to) => Ok(Object::Own(node.object)),
                    Some(_) => self.give_handle(to, id).map(Object::Handle),
                    None => Err(Failure::Unknown),
                },
            };
            match object {
                Ok(object) => message.objects.push((at, object)),
                Err(e) => {
                    self.take_back(to, message);
                    return Err(e);
                }
            }
        }
        Ok(message)
    }

    /// Undoes [`carry`](Self::carry) for a message that nobody gets.
    fn take_back(&mut self, to: i32, message: Message) {
        for (_, object) in message.objects {
            match object {
                Object::Own(_) => {}
                Object::Handle(handle) => self.release(to, handle),
                Object::File(fd) => {
                    let binder = self.processes.get(&to).and_then(|process| process.binder.upgrade());
                    self.closes.extend(binder.and_then(|binder| binder.os()).map(|os| (os, fd)));
                }
            }
        }
    }

    /// Sends a call on its way. Gives its number when there will be an answer.
    pub fn send(
        &mut self,
        from: &Binder,
        target: Handle,
        code: u32,
        flags: u32,
        data: &Message,
        parent: Option<u64>,
    ) -> Result<Option<u64>, Failure> {
        let node_id = self.node_of(from.pid, target)?;
        let node = self.nodes.get(&node_id).ok_or(Failure::Unknown)?;
        let (to, object) = (node.owner.ok_or(Failure::Dead)?, node.object);
        let (size, is_one_way) = (data.bytes.len(), flags & ONE_WAY != 0);
        let process = self.processes.get(&to).ok_or(Failure::Dead)?;
        if process.used + size > ROOM || is_one_way && process.used_one_way + size > ROOM / 2 {
            return Err(Failure::TooLarge);
        }
        let (data, brought) = self.carry(from.pid, to, data)?;
        let id = self.number();
        if let Some(process) = self.processes.get_mut(&to) {
            process.used += size;
            process.used_one_way += if is_one_way { size } else { 0 };
        }
        let flight = Flight {
            from: (!is_one_way).then_some(from.pid),
            sender: from.pid,
            to,
            node: node_id,
            parent,
            work: VecDeque::new(),
            answer: None,
            brought,
            brought_back: Hold::default(),
            bell: Arc::default(),
        };
        self.flights.insert(id, flight);
        let pid = if is_one_way { 0 } else { from.pid };
        let incoming = Incoming { object, code, flags, data, pid, uid: from.uid };
        let work = Work::Call(Call { receipt: Receipt { id, size, is_one_way }, incoming });
        let node = self.nodes.get_mut(&node_id).ok_or(Failure::Unknown)?;
        node.count += 1;
        if is_one_way {
            if node.is_busy {
                node.waiting.push_back(work);
            } else {
                node.is_busy = true;
                self.push(to, work);
            }
            return Ok(None);
        }
        // A thread of the other process that waits for this one does the work.
        let mut at = parent;
        while let Some(flight) = at.and_then(|id| self.flights.get_mut(&id)) {
            if flight.from == Some(to) {
                flight.work.push_back(work);
                flight.bell.notify_one();
                return Ok(Some(id));
            }
            at = flight.parent;
        }
        self.push(to, work);
        Ok(Some(id))
    }

    /// If a one-way call is on its way to any process, or somebody works on one.
    pub fn has_one_way(&self) -> bool {
        self.flights.values().any(|flight| flight.from.is_none())
    }

    /// If a process has one-way calls of another one that wait, or works on one.
    pub fn is_calling(&self, sender: i32, to: i32) -> bool {
        self.flights
            .values()
            .any(|flight| flight.from.is_none() && (flight.sender, flight.to) == (sender, to))
    }

    /// What the thread that waits for an answer does next: it takes the answer, works on a call back, or waits. The objects in
    /// the answer are held until it lets them go.
    pub fn next_for(&mut self, id: u64) -> ControlFlow<Answer, Result<Work, Arc<Condvar>>> {
        let Some(flight) = self.flights.get_mut(&id) else {
            return ControlFlow::Break((Err(Failure::Dead), Hold::default()));
        };
        if let Some(answer) = flight.answer.take() {
            let hold = std::mem::take(&mut flight.brought_back);
            self.drop_flight(id);
            return ControlFlow::Break((answer, hold));
        }
        ControlFlow::Continue(flight.work.pop_front().ok_or(flight.bell.clone()))
    }

    /// What a thread for calls does next. `None` when the process has ended.
    pub fn next_of(&mut self, pid: i32) -> Option<Result<Work, Arc<Condvar>>> {
        let process = self.processes.get_mut(&pid)?;
        let work = process.work.pop_front();
        process.idle += work.is_none() as usize;
        Some(work.ok_or(process.bell.clone()))
    }

    /// A thread has waited for work.
    pub fn is_back(&mut self, pid: i32) {
        self.processes.entry(pid).and_modify(|process| process.idle -= 1);
    }

    fn drop_flight(&mut self, id: u64) {
        if let Some(flight) = self.flights.remove(&id) {
            self.drop_node(flight.node);
            self.let_go(flight.brought);
            self.let_go(flight.brought_back);
        }
    }

    /// The work on a call is done.
    pub fn answer(&mut self, from: i32, call: Receipt, answer: Result<&Message, Failure>) {
        if let Some(process) = self.processes.get_mut(&from) {
            process.used -= call.size;
            process.used_one_way -= if call.is_one_way { call.size } else { 0 };
        }
        let id = call.id;
        // The caller can have ended.
        let Some(flight) = self.flights.get_mut(&id) else { return };
        let (node, to) = (flight.node, flight.from);
        let brought = std::mem::take(&mut flight.brought);
        self.let_go(brought);
        match to {
            None => {
                let next = self.nodes.get_mut(&node).and_then(|node| {
                    let next = node.waiting.pop_front();
                    node.is_busy = next.is_some();
                    next
                });
                if let Some(work) = next {
                    self.push(from, work);
                }
                self.drop_flight(id);
            }
            Some(to) => {
                let answer = answer.and_then(|message| {
                    if message.bytes.len() > ROOM {
                        return Err(Failure::TooLarge);
                    }
                    self.carry(from, to, message)
                });
                let (answer, hold) = match answer {
                    Ok((answer, hold)) => (Ok(answer), hold),
                    Err(e) => (Err(e), Hold::default()),
                };
                match self.flights.get_mut(&id).filter(|flight| flight.answer.is_none()) {
                    Some(flight) => flight.brought_back = hold,
                    // The caller has an answer already, because one of both has ended.
                    None => self.let_go(hold),
                }
                self.set_answer(id, answer);
            }
        }
    }

    fn set_answer(&mut self, id: u64, answer: Result<Message, Failure>) {
        if let Some(flight) = self.flights.get_mut(&id) {
            flight.answer.get_or_insert(answer);
            flight.bell.notify_all();
        }
    }

    pub fn release(&mut self, pid: i32, handle: Handle) {
        let Some(process) = self.processes.get_mut(&pid) else { return };
        let Some(held) = process.handles.get_mut(&handle.0) else { return };
        held.count -= 1;
        if held.count == 0 {
            let node = held.node;
            process.handles.remove(&handle.0);
            self.drop_node(node);
        }
    }

    pub fn link(&mut self, pid: i32, handle: Handle, cookie: u64) -> Result<(), Failure> {
        if !self.is_alive(pid, handle) {
            self.node_of(pid, handle)?;
            self.push(pid, Work::Died(cookie));
            return Ok(());
        }
        // The manager is there as long as the app.
        if handle != MANAGER
            && let Some(held) = self.processes.get_mut(&pid).and_then(|p| p.handles.get_mut(&handle.0))
        {
            held.links.push(cookie);
        }
        Ok(())
    }

    pub fn unlink(&mut self, pid: i32, handle: Handle, cookie: u64) -> bool {
        let held = self.processes.get_mut(&pid).and_then(|process| process.handles.get_mut(&handle.0));
        let Some(held) = held else { return false };
        let at = held.links.iter().position(|link| *link == cookie);
        at.map(|at| held.links.remove(at)).is_some()
    }

    /// The process with an object, and the number that it has there.
    pub fn owner_of(&self, pid: i32, handle: Handle) -> Option<(Arc<Binder>, u64)> {
        let node = self.nodes.get(&self.node_of(pid, handle).ok()?)?;
        Some((self.processes.get(&node.owner?)?.binder.upgrade()?, node.object))
    }

    pub fn is_alive(&self, pid: i32, handle: Handle) -> bool {
        let node = self.node_of(pid, handle).ok().and_then(|id| self.nodes.get(&id));
        node.is_some_and(|node| node.owner.is_some())
    }

    /// False when there is a manager already.
    pub fn set_manager(&mut self, pid: i32, object: u64) -> bool {
        let node = self.processes.get(&pid).and_then(|process| process.own.get(&object).copied());
        let Some(id) = node.filter(|_| self.manager.is_none()) else { return false };
        self.nodes.entry(id).and_modify(|node| node.count += 1);
        self.manager = Some(id);
        true
    }

    /// The number of the next thread of a process.
    pub fn name_thread(&mut self, pid: i32) -> Option<usize> {
        let process = self.processes.get_mut(&pid)?;
        process.names += 1;
        Some(process.names)
    }

    /// There is no new thread for a process. Without any other, nobody answers.
    pub fn no_thread(&mut self, pid: i32) {
        let Some(process) = self.processes.get_mut(&pid) else { return };
        process.threads -= 1;
        if process.threads > 0 {
            return;
        }
        let waits = |work: &Work| matches!(work, Work::Call(call) if !call.receipt.is_one_way);
        let (calls, others): (VecDeque<_>, _) =
            std::mem::take(&mut process.work).into_iter().partition(waits);
        process.work = others;
        for work in calls {
            if let Work::Call(call) = work {
                self.take_back(pid, call.incoming.data);
                self.answer(pid, call.receipt, Err(Failure::NoThread));
            }
        }
    }

    /// Nobody answers for the object any more, and those who wait for its end hear of it.
    fn end_node(&mut self, id: u64) {
        if self.manager == Some(id) {
            self.manager = None;
            self.drop_node(id);
        }
        if let Some(node) = self.nodes.get_mut(&id) {
            node.owner = None;
        }
        let mut told = vec![];
        for (other, process) in &mut self.processes {
            let held = process.handles.values_mut().filter(|held| held.node == id);
            told.extend(held.flat_map(|held| held.links.drain(..)).map(|cookie| (*other, cookie)));
        }
        told.into_iter().for_each(|(other, cookie)| self.push(other, Work::Died(cookie)));
    }

    /// Ends some objects of a process that goes on. Nobody waits any more for what they do.
    pub fn end_objects(&mut self, pid: i32, objects: &[u64]) {
        let Some(process) = self.processes.get_mut(&pid) else { return };
        let gone: Vec<u64> = objects.iter().filter_map(|object| process.own.remove(object)).collect();
        gone.iter().for_each(|id| self.end_node(*id));
        let is_to = |flight: &Flight| flight.from.is_some() && gone.contains(&flight.node);
        let calls: Vec<u64> = self.flights.iter().filter(|(_, f)| is_to(f)).map(|(id, _)| *id).collect();
        calls.into_iter().for_each(|id| self.set_answer(id, Err(Failure::Dead)));
    }

    pub fn end(&mut self, pid: i32) {
        let Some(process) = self.processes.remove(&pid) else { return };
        process.bell.notify_all();
        for id in process.own.values() {
            self.end_node(*id);
            self.nodes.entry(*id).and_modify(|node| node.waiting.clear());
        }
        process.handles.into_values().for_each(|held| self.drop_node(held.node));
        let ids: Vec<u64> = self.flights.keys().copied().collect();
        for id in ids {
            let Some(flight) = self.flights.get(&id) else { continue };
            let is_to = flight.to == pid;
            if is_to && flight.from.is_none() {
                self.drop_flight(id);
            } else if is_to || flight.from == Some(pid) {
                self.set_answer(id, Err(Failure::Dead));
            }
        }
    }
}
