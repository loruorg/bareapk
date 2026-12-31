//! Work for the disk that goes on behind an app which has waited long enough.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;

use parking_lot::Mutex;

use crate::errno::Result;

type Work = Box<dyn FnOnce() -> Result<()> + Send>;

#[derive(Default)]
struct Queue {
    waiting: VecDeque<(Work, SyncSender<Result<()>>)>,
    has_thread: bool,
}

/// Does its work one after the other, on a thread that is only there while there is some.
#[derive(Default)]
pub(crate) struct Behind(Arc<Mutex<Queue>>);

impl Behind {
    /// Returns when the work is done, or after `limit`. Then the work goes on, and nobody hears of its errors: the app has
    /// gone on too.
    pub fn work(&self, limit: Duration, work: Work) -> Result<()> {
        let (tell, told) = sync_channel(1);
        let mut queue = self.0.lock();
        if !queue.has_thread {
            let own = self.0.clone();
            let thread = std::thread::Builder::new().name("disk".into());
            if thread.spawn(move || run(&own)).is_err() {
                drop(queue);
                return work();
            }
            queue.has_thread = true;
        }
        queue.waiting.push_back((work, tell));
        drop(queue);
        told.recv_timeout(limit).unwrap_or(Ok(()))
    }
}

fn run(queue: &Mutex<Queue>) {
    loop {
        let next = {
            let mut queue = queue.lock();
            let next = queue.waiting.pop_front();
            queue.has_thread = next.is_some();
            next
        };
        let Some((work, tell)) = next else { return };
        // Nobody may listen any more.
        let _ = tell.send(work());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::errno::Errno;

    #[test]
    fn slow_work_goes_on_in_order() {
        let (behind, done) = (Behind::default(), Arc::new(Mutex::new(Vec::new())));
        let work = |name: u32, takes: u64, result| -> Work {
            let done = done.clone();
            Box::new(move || {
                std::thread::sleep(Duration::from_millis(takes));
                done.lock().push(name);
                result
            })
        };
        let long = Duration::from_secs(20);
        assert_eq!(behind.work(long, work(1, 0, Ok(()))), Ok(()));
        assert_eq!(behind.work(long, work(2, 0, Err(Errno::EIO))), Err(Errno::EIO));
        let start = Instant::now();
        assert_eq!(behind.work(Duration::from_millis(20), work(3, 1000, Err(Errno::EIO))), Ok(()));
        assert!(start.elapsed() < Duration::from_millis(900), "{:?}", start.elapsed());
        assert_eq!(*done.lock(), [1, 2]);
        // The next one waits for its turn.
        assert_eq!(behind.work(long, work(4, 0, Ok(()))), Ok(()));
        assert_eq!(*done.lock(), [1, 2, 3, 4]);
        while behind.0.lock().has_thread {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
