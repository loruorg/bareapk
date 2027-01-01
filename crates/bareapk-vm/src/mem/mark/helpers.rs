//! Several threads that follow references together while the app stands still.
//!
//! On a busy computer the system can start a thread long after it was asked to, and can put each thread aside. So the collector
//! waits only for a helper that has objects in its hands. One that comes when all is done finds the door closed, and one that
//! rests has handed over all that it found.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use super::Marker;

/// Objects that a thread gives to another one at once.
const CHUNK: usize = 512;

/// Threads that were asked for and have not begun. More of them would not come earlier.
static LATE: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct State {
    /// Threads that came in, the collector too.
    inside: usize,
    /// How many of them have no work.
    resting: usize,
    /// All is done. Nobody gets work any more.
    is_closed: bool,
    has_failed: bool,
    chunks: Vec<Vec<u32>>,
    /// What those who rest have found.
    found: Vec<u32>,
}

/// Where the threads meet. A late helper has only this, and nothing of the collector.
struct Door {
    state: Mutex<State>,
    changed: Condvar,
    /// Goes up with each change that somebody who rests wants to hear of.
    news: AtomicU32,
    /// A copy of the number in the state, for those who work.
    resting: AtomicUsize,
}

impl Door {
    fn new(chunks: Vec<Vec<u32>>) -> Self {
        let state = State { inside: 1, chunks, ..State::default() };
        Door {
            state: Mutex::new(state),
            changed: Condvar::new(),
            news: AtomicU32::new(0),
            resting: AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tell(&self) {
        self.news.fetch_add(1, Relaxed);
        self.changed.notify_all();
    }

    /// The first work of a helper. None if it came too late.
    fn enter(&self) -> Option<Vec<u32>> {
        let mut state = self.lock();
        if state.is_closed {
            return None;
        }
        state.inside += 1;
        self.wait_for_work(state)
    }

    fn give(&self, chunk: Vec<u32>) {
        self.lock().chunks.push(chunk);
        self.tell();
    }

    /// For a thread without work: it hands over what it has found, and gets new work. None when all is done.
    fn rest(&self, found: &mut Vec<u32>) -> Option<Vec<u32>> {
        let mut state = self.lock();
        state.found.append(found);
        self.wait_for_work(state)
    }

    fn wait_for_work<'a>(&'a self, mut state: MutexGuard<'a, State>) -> Option<Vec<u32>> {
        state.resting += 1;
        loop {
            self.resting.store(state.resting, Relaxed);
            if let Some(chunk) = state.chunks.pop() {
                state.resting -= 1;
                self.resting.store(state.resting, Relaxed);
                return Some(chunk);
            }
            if !state.is_closed && state.resting == state.inside {
                state.is_closed = true;
                self.tell();
            }
            if state.is_closed {
                return None;
            }
            state = self.wait(state);
        }
    }

    /// Until there are news. To give the processor away for a moment is no way to wait: a system can give a whole time slice to
    /// each thread of other programs first. A thread that is woken comes before them.
    fn wait<'a>(&'a self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        /// About the time of one part. To sleep and to wake takes longer.
        const TURNS: usize = 400;
        let seen = self.news.load(Relaxed);
        drop(state);
        for _ in 0..TURNS {
            if self.news.load(Relaxed) != seen {
                return self.lock();
            }
            std::hint::spin_loop();
        }
        // The number changes before the sleepers are woken, and they look again with the lock.
        let state = self.lock();
        let is_old = |_: &mut State| self.news.load(Relaxed) == seen;
        self.changed.wait_while(state, is_old).unwrap_or_else(|e| e.into_inner())
    }
}

/// A helper that is inside. After a panic it has no work, and the collector says so.
struct Helper<'a>(&'a Door);

impl Drop for Helper<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut state = self.0.lock();
            state.has_failed = true;
            state.resting += 1;
            drop(state);
            self.0.tell();
        }
    }
}

/// The collector. All helpers must rest before what they look at goes away, also after a panic.
struct Leader(Arc<Door>);

impl Drop for Leader {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        if state.is_closed {
            return;
        }
        state.is_closed = true;
        state.chunks.clear();
        while state.resting + 1 < state.inside {
            state = self.0.wait(state);
        }
    }
}

/// The place of something that several threads may use.
fn place_of<T: Sync>(shared: &T) -> usize {
    std::ptr::from_ref(shared) as usize
}

impl Marker<'_> {
    /// Marks with several threads until none has work left.
    fn drain_shared(&mut self, door: &Door) {
        loop {
            while let Some(o) = self.stack.pop() {
                self.scan(o);
                if self.stack.len() > CHUNK * 2 && door.resting.load(Relaxed) > 0 {
                    door.give(self.stack.drain(..CHUNK).collect());
                }
            }
            let Some(chunk) = door.rest(&mut self.found) else { return };
            self.stack = chunk;
        }
    }

    /// Follows all references, with the help of other threads if there are many.
    pub fn drain_parallel(&mut self, workers: usize) {
        /// To start the threads takes about as long as these objects.
        const FEW: usize = 8192;
        for _ in 0..FEW {
            let Some(o) = self.stack.pop() else { return };
            self.scan(o);
        }
        let helpers = workers.saturating_sub(1 + LATE.load(Relaxed));
        if helpers == 0 {
            return self.drain();
        }
        let chunks = self.stack.chunks(CHUNK).map(<[u32]>::to_vec).collect();
        self.stack.clear();
        let example = self.helper();
        let place = place_of(&example);
        let leader = Leader(Arc::new(Door::new(chunks)));
        let door = &*leader.0;
        for _ in 0..helpers {
            let door = leader.0.clone();
            let help = move || {
                LATE.fetch_sub(1, Relaxed);
                let Some(chunk) = door.enter() else { return };
                let _inside = Helper(&door);
                // SAFETY: the collector keeps the example until all who are inside rest and the door is closed. From then on
                // nobody gets work, and without work no helper looks at it or at the heap.
                let example = unsafe { &*(place as *const Marker<'_>) };
                let mut m = example.helper();
                // A thread with sound waits for this one too.
                let _hurry = m.vm.os().hurry();
                m.stack = chunk;
                m.drain_shared(&door);
            };
            LATE.fetch_add(1, Relaxed);
            // With fewer helpers it only takes longer.
            if std::thread::Builder::new().name("gc".into()).spawn(help).is_err() {
                LATE.fetch_sub(1, Relaxed);
                break;
            }
        }
        self.drain_shared(door);
        let mut state = door.lock();
        self.found.append(&mut state.found);
        // That means damaged memory, and going on would hide it.
        assert!(!state.has_failed, "a thread of the collector failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_waits_for_a_helper_that_comes_late() {
        let door = Door::new(vec![vec![1]]);
        assert_eq!(door.rest(&mut vec![]), Some(vec![1]));
        assert_eq!(door.rest(&mut vec![2]), None, "the collector is alone");
        assert_eq!(door.enter(), None, "a late one");
        assert_eq!(door.lock().found, [2]);
    }

    #[test]
    fn the_collector_waits_for_a_helper_with_work() {
        let door = Arc::new(Door::new(vec![vec![1]]));
        assert_eq!(door.enter(), Some(vec![1]));
        let helper = door.clone();
        let helper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            helper.give(vec![3]);
            std::thread::sleep(std::time::Duration::from_millis(50));
            helper.rest(&mut vec![4])
        });
        assert_eq!(door.rest(&mut vec![]), Some(vec![3]));
        assert_eq!(door.rest(&mut vec![5]), None);
        assert_eq!(door.lock().found, [5, 4]);
        assert_eq!(helper.join().unwrap(), None);
    }

    #[test]
    fn a_failed_helper_holds_nobody_up() {
        let leader = Leader(Arc::new(Door::new(vec![vec![1]])));
        let door = leader.0.clone();
        let failed = std::thread::spawn(move || {
            let _work = door.enter();
            let _inside = Helper(&door);
            panic!("a broken object");
        });
        assert!(failed.join().is_err());
        assert_eq!(leader.0.rest(&mut vec![]), None);
        assert!(leader.0.lock().has_failed);
    }
}
