//! Whose turn it is among processes that share their addresses.
//!
//! All threads of one process run together, and no thread of another process does. A thread that waits in a call of the kernel
//! lets the others in. When nobody waits, a process keeps its turn for a moment, because the change costs the copies of
//! [`copies`](super::copies).

use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};

use super::{Memory, State};
use crate::errno::Result;

/// A process has the memory for this long when others want it.
const SLICE: Duration = Duration::from_millis(10);
/// The changes take at most one part in this many of the time.
const SHARE: u32 = 10;
/// But a computer with much to do can stop a thread in the middle of a change, and that must not make a turn long.
const LONGEST: Duration = Duration::from_millis(100);
/// The time between two questions to a process that has had its time.
const PAUSE: Duration = Duration::from_millis(1);
/// A thread can wait for a lock of the host whose owner has given way. After this long the owner goes on.
const PATIENCE: Duration = Duration::from_millis(100);

/// The side of a process that runs the code of the guest.
pub trait Neighbor: Send + Sync {
    /// Another process wants the memory: each thread leaves the code of the guest soon and calls
    /// [`Task::give_way`](crate::Task::give_way).
    fn look_up(&self);

    /// Code in this range is not the same as before.
    fn code_changed(&self, range: Range<usize>);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ticket {
    Process(u32),
    /// A thread that is about to make a copy of its process. No other thread runs then.
    Fork(u64),
}

struct Order {
    /// The process whose turn it is.
    holder: u32,
    /// Its threads that use the memory.
    inside: usize,
    since: Instant,
    slice: Duration,
    /// Since when it is asked to give way.
    asked: Option<Instant>,
    /// Who comes next.
    line: VecDeque<Ticket>,
    forks: u64,
    all: BTreeMap<u32, Option<Arc<dyn Neighbor>>>,
}

pub(super) struct Turns {
    state: Arc<Mutex<State>>,
    order: Mutex<Order>,
    changed: Condvar,
    /// The holder has had its time, and somebody waits.
    is_wanted: AtomicBool,
}

/// The part of one process in the order.
#[derive(Clone)]
pub(crate) struct Turn {
    turns: Arc<Turns>,
    me: u32,
}

impl Order {
    /// Gives the turn to a process. No thread uses the memory.
    fn give(&mut self, turns: &Turns, to: u32) {
        let begin = Instant::now();
        if self.holder != to {
            self.holder = to;
            let code = turns.state.lock().show(to);
            if let Some(Some(neighbor)) = self.all.get(&to) {
                code.into_iter().for_each(|range| neighbor.code_changed(range));
            }
        }
        self.begin(turns);
        self.slice = ((self.since - begin) * SHARE).clamp(SLICE, LONGEST);
    }

    /// The holder has a whole slice from now on.
    fn begin(&mut self, turns: &Turns) {
        (self.since, self.asked) = (Instant::now(), None);
        turns.is_wanted.store(false, Ordering::SeqCst);
    }
}

impl Turns {
    /// Waits for a change in the order, without the lock. A holder that has had its time is asked to give way.
    fn wait(&self, order: &mut MutexGuard<'_, Order>) {
        let (now, end) = (Instant::now(), order.since + order.slice);
        if now < end {
            self.changed.wait_until(order, end);
            return;
        }
        if order.inside > 0 {
            order.asked.get_or_insert(now);
            self.is_wanted.store(true, Ordering::SeqCst);
            if let Some(Some(neighbor)) = order.all.get(&order.holder).cloned() {
                // It can end now, and its end needs the order.
                MutexGuard::unlocked(order, || neighbor.look_up());
                if order.inside == 0 {
                    return;
                }
            }
        }
        // When nobody is inside, the next one in the line is on its way.
        self.changed.wait_for(order, PAUSE);
    }

    fn quit(&self, me: u32) {
        let mut order = self.order.lock();
        let gone = order.all.remove(&me);
        order.line.retain(|ticket| *ticket != Ticket::Process(me));
        if order.holder == me {
            // A thread that is still there hangs, and it finds no way back.
            (order.holder, order.inside) = (0, 0);
        }
        drop(order);
        drop(gone);
        self.changed.notify_all();
    }
}

impl Turn {
    /// Waits until the calling thread can use the memory.
    pub fn enter(&self) {
        let ticket = Ticket::Process(self.me);
        let mut order = self.turns.order.lock();
        loop {
            let is_mine = order.holder == self.me;
            if is_mine && order.line.is_empty() {
                order.inside += 1;
                return;
            }
            if !order.all.contains_key(&self.me) {
                if order.all.is_empty() {
                    return;
                }
                drop(order);
                // The memory belongs to others now, so this thread of a process that is gone must not go on.
                loop {
                    std::thread::park();
                }
            }
            let is_early = order.since.elapsed() < order.slice;
            let is_stuck = order.inside > 0 && order.asked.is_some_and(|at| at.elapsed() > PATIENCE);
            if is_mine && (is_early || is_stuck || order.line.iter().all(|t| *t == ticket)) {
                if is_stuck {
                    order.begin(&self.turns);
                }
                order.line.retain(|t| *t != ticket);
                order.inside += 1;
                return;
            }
            if order.inside == 0 && order.line.front().is_none_or(|t| *t == ticket) {
                order.line.pop_front();
                order.give(&self.turns, self.me);
                order.inside = 1;
                self.turns.changed.notify_all();
                return;
            }
            if !order.line.contains(&ticket) {
                order.line.push_back(ticket);
            }
            self.turns.wait(&mut order);
        }
    }

    /// The calling thread does not use the memory any more.
    pub fn leave(&self) {
        let mut order = self.turns.order.lock();
        if order.holder != self.me {
            return;
        }
        order.inside = order.inside.saturating_sub(1);
        if order.inside == 0 && !order.line.is_empty() {
            drop(order);
            self.turns.changed.notify_all();
        }
    }

    pub fn is_wanted(&self) -> bool {
        self.turns.is_wanted.load(Ordering::Relaxed)
    }

    /// Makes a process with a copy of the memory. The calling thread has the turn, and after this the copy has it.
    fn split(&self) -> Result<Turn> {
        let mut order = self.turns.order.lock();
        order.inside = order.inside.saturating_sub(1);
        order.forks += 1;
        let ticket = Ticket::Fork(order.forks);
        order.line.push_front(ticket);
        // The time of the other threads is over.
        let now = Instant::now();
        order.since = now.checked_sub(order.slice).unwrap_or(now);
        while order.inside > 0 || order.line.front() != Some(&ticket) {
            self.turns.wait(&mut order);
        }
        order.line.pop_front();
        order.give(&self.turns, self.me);
        order.inside = 1;
        let copy = self.turns.state.lock().copy(self.me)?;
        order.holder = copy;
        order.all.insert(copy, None);
        Ok(Turn { turns: self.turns.clone(), me: copy })
    }
}

impl Memory {
    /// The order of this process and its copies. The first call makes it, and each one sets who hears from the others.
    pub(crate) fn take_turns(&self, neighbor: Arc<dyn Neighbor>) -> Turn {
        let turns = self.turns.get_or_init(|| {
            let order = Order {
                holder: self.me,
                inside: 0,
                since: Instant::now(),
                slice: SLICE,
                asked: None,
                line: VecDeque::new(),
                forks: 0,
                all: BTreeMap::new(),
            };
            Arc::new(Turns {
                state: self.state.clone(),
                order: Mutex::new(order),
                changed: Condvar::new(),
                is_wanted: AtomicBool::new(false),
            })
        });
        turns.order.lock().all.insert(self.me, Some(neighbor));
        Turn { turns: turns.clone(), me: self.me }
    }

    /// The memory of a copy of this process, whose turn it is after this. `ENOMEM` when there is too much of it.
    pub(crate) fn copy(&self, turn: &Turn) -> Result<(Memory, Turn)> {
        let copy = turn.split()?;
        let (state, me, turns) = (copy.turns.state.clone(), copy.me, copy.turns.clone().into());
        Ok((Memory { state, me, turns, cold: Default::default() }, copy))
    }

    /// Nobody needs the contents any more. For the last thread of a process that has ended, before it gives way.
    pub(crate) fn give_up(&self) {
        self.state.lock().give_up(self.me);
    }

    /// Gives all memory back. What copies of the process have too stays.
    pub(crate) fn clear(&self) {
        if let Some(turns) = self.turns.get() {
            let code = self.state.lock().own_code(self.me);
            let neighbor = turns.order.lock().all.get(&self.me).cloned().flatten();
            // Before others can have the place.
            if let Some(neighbor) = neighbor {
                code.into_iter().for_each(|range| neighbor.code_changed(range));
            }
        }
        let mut state = self.state.lock();
        for a in state.member(self.me).table.areas.values() {
            self.let_go(a.start, a.end);
        }
        state.clear(self.me);
        drop(state);
        self.quit();
    }

    /// The process is gone, and others do not wait for it.
    pub(crate) fn quit(&self) {
        if let Some(turns) = self.turns.get() {
            turns.quit(self.me);
        }
    }
}

impl Drop for Memory {
    /// Each thread of a process has its kernel, and so has the runtime. So with the last of them nobody uses the memory any more.
    fn drop(&mut self) {
        self.clear();
        self.state.lock().members.remove(&self.me);
    }
}
