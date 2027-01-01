//! An order for threads. Each begins its work when the ones before it are done with theirs.

use std::sync::mpsc::{Receiver, Sender, channel};

use parking_lot::Mutex;

/// Gives out the places.
#[derive(Default)]
pub(crate) struct Turns(Mutex<Option<Receiver<()>>>);

/// A place in the order. The next one comes when this is dropped.
pub(crate) struct Turn {
    before: Option<Receiver<()>>,
    _ends: Sender<()>,
}

impl Turns {
    pub fn next(&self) -> Turn {
        let (ends, ended) = channel();
        Turn { before: self.0.lock().replace(ended), _ends: ends }
    }
}

impl Turn {
    /// Waits until the one before is gone.
    pub fn wait(&self) {
        if let Some(before) = &self.before {
            // Nobody sends. The error says that the other end was dropped.
            let _ = before.recv();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_late_thread_keeps_its_place() {
        let (turns, all) = (Turns::default(), Arc::new(Mutex::new(Vec::new())));
        let threads = (0..8u32).map(|n| {
            let (turn, all) = (turns.next(), all.clone());
            std::thread::spawn(move || {
                // The first one comes last.
                std::thread::sleep(Duration::from_millis(u64::from(8 - n) * 5));
                turn.wait();
                all.lock().push(n);
            })
        });
        threads.collect::<Vec<_>>().into_iter().for_each(|thread| thread.join().unwrap());
        assert_eq!(*all.lock(), [0, 1, 2, 3, 4, 5, 6, 7]);
    }
}
