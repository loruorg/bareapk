//! Several threads that follow references together while the app stands still.

use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};

use super::Marker;

/// Objects that a thread gives to another one at once.
const CHUNK: usize = 512;
const INSIDE: u32 = 1;
const IDLE: u32 = 1 << 8;
const CLOSED: u32 = 1 << 16;
const FAILED: u32 = 1 << 17;

/// Lets helpers in as long as there is work. On a busy computer the system can start one of them so late that all is done. It
/// finds the door closed then, and the app has not waited for it.
///
/// The number says how many are inside, how many of them have no work, whether the door is closed, and whether a helper has
/// failed.
struct Door(AtomicU32);

impl Door {
    fn enter(&self) -> bool {
        let inside = |n: u32| (n & CLOSED == 0).then_some(n + INSIDE);
        self.0.try_update(SeqCst, SeqCst, inside).is_ok()
    }

    fn inside(&self) -> u32 {
        self.0.load(SeqCst) % IDLE
    }

    fn has_idle(&self) -> bool {
        self.0.load(Relaxed) % CLOSED >= IDLE
    }

    /// Closes the door if nobody inside has work. True if it is closed.
    fn close_if_done(&self) -> bool {
        let close = |n: u32| (n & CLOSED != 0 || n % IDLE == n % CLOSED / IDLE).then_some(n | CLOSED);
        self.0.try_update(SeqCst, SeqCst, close).is_ok()
    }
}

/// Somebody who is inside. All who came in must be out before what they work on goes away, also after a panic.
struct Helper<'a>(&'a Door);

impl Drop for Helper<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.0.fetch_or(FAILED, SeqCst);
        }
        self.0.0.fetch_sub(INSIDE, SeqCst);
    }
}

struct Leader(Arc<Door>);

impl Drop for Leader {
    fn drop(&mut self) {
        self.0.0.fetch_or(CLOSED, SeqCst);
        while self.0.inside() > 1 {
            std::thread::yield_now();
        }
    }
}

/// What the threads share.
struct Work<'a> {
    door: &'a Door,
    chunks: Mutex<Vec<Vec<u32>>>,
    /// What the helpers have found.
    found: Mutex<Vec<u32>>,
    /// The marker that each helper copies.
    example: Marker<'a>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The place of something that several threads may use.
fn place_of<T: Sync>(shared: &T) -> usize {
    std::ptr::from_ref(shared) as usize
}

impl Marker<'_> {
    fn drain_shared(&mut self, work: &Work<'_>) {
        loop {
            while let Some(o) = self.stack.pop() {
                self.scan(o);
                if self.stack.len() > CHUNK * 2 && work.door.has_idle() {
                    let part = self.stack.drain(..CHUNK).collect();
                    lock(&work.chunks).push(part);
                }
            }
            work.door.0.fetch_add(IDLE, SeqCst);
            let part = loop {
                if let Some(part) = lock(&work.chunks).pop() {
                    break Some(part);
                }
                // A thread that still works can hand out chunks. It looks for the last ones itself.
                if work.door.close_if_done() {
                    break None;
                }
                std::thread::yield_now();
            };
            work.door.0.fetch_sub(IDLE, SeqCst);
            let Some(part) = part else { return };
            self.stack = part;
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
        if workers < 2 {
            return self.drain();
        }
        let parts = self.stack.chunks(CHUNK).map(<[u32]>::to_vec).collect();
        self.stack.clear();
        let door = Arc::new(Door(AtomicU32::new(INSIDE)));
        let work =
            Work { door: &door, chunks: Mutex::new(parts), found: Mutex::default(), example: self.helper() };
        let leader = Leader(door.clone());
        let place = place_of(&work);
        for _ in 1..workers {
            let door = door.clone();
            let help = move || {
                if !door.enter() {
                    return;
                }
                let _inside = Helper(&door);
                // SAFETY: the leader keeps this until everybody is out again, and it lets nobody in afterwards.
                let work = unsafe { &*(place as *const Work<'_>) };
                let mut m = work.example.helper();
                // A thread with sound waits for this one too.
                let _hurry = m.vm.os().hurry();
                m.drain_shared(work);
                lock(&work.found).append(&mut m.found);
            };
            // With fewer helpers it only takes longer.
            if std::thread::Builder::new().name("gc".into()).spawn(help).is_err() {
                break;
            }
        }
        self.drain_shared(&work);
        drop(leader);
        self.found.append(&mut lock(&work.found));
        // That means damaged memory, and going on would hide it.
        assert!(door.0.load(SeqCst) & FAILED == 0, "a thread of the collector failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_waits_for_a_helper_that_comes_late() {
        let door = Arc::new(Door(AtomicU32::new(INSIDE)));
        let leader = Leader(door.clone());
        assert!(door.enter());
        let helper = Helper(&door);
        door.0.fetch_add(IDLE, SeqCst);
        assert!(!door.close_if_done(), "one of both has work");
        door.0.fetch_add(IDLE, SeqCst);
        assert!(door.close_if_done() && door.close_if_done());
        assert!(!door.enter(), "a late one");
        drop(helper);
        drop(leader);
        assert_eq!(door.inside(), 1);
    }
}
