//! A thread that does work in its order, some of it at a later time. It goes away when there is none for a while.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

const REST: Duration = Duration::from_secs(5);
/// Pages can have elements deep inside of each other.
const STACK: usize = 8 << 20;

type Work = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    work: VecDeque<Work>,
    later: Vec<(Instant, Work)>,
    has_thread: bool,
}

pub struct Worker {
    name: &'static str,
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Worker {
    pub fn new(name: &'static str) -> Self {
        Self { name, queue: Arc::default() }
    }

    pub fn run(&self, work: impl FnOnce() + Send + 'static) {
        self.change(|queue| queue.work.push_back(Box::new(work)));
    }

    pub fn run_at(&self, when: Instant, work: impl FnOnce() + Send + 'static) {
        self.change(|queue| queue.later.push((when, Box::new(work))));
    }

    fn change(&self, change: impl FnOnce(&mut Queue)) {
        let mut queue = self.queue.0.lock();
        change(&mut queue);
        self.queue.1.notify_one();
        if !queue.has_thread {
            let own = self.queue.clone();
            let thread = std::thread::Builder::new().name(self.name.into()).stack_size(STACK);
            queue.has_thread = thread.spawn(move || serve(&own)).is_ok();
        }
    }
}

fn serve((queue, more): &(Mutex<Queue>, Condvar)) {
    loop {
        let next = {
            let mut own = queue.lock();
            let end = Instant::now() + REST;
            loop {
                let now = Instant::now();
                let due = own.later.iter().position(|(when, _)| *when <= now);
                if let Some(at) = due {
                    break own.later.remove(at).1;
                }
                if let Some(work) = own.work.pop_front() {
                    break work;
                }
                if own.later.is_empty() && now >= end {
                    own.has_thread = false;
                    return;
                }
                let next = own.later.iter().map(|(when, _)| *when).min().unwrap_or(end);
                more.wait_until(&mut own, next);
            }
        };
        next();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn work_is_done_in_order_and_on_time() {
        let worker = Worker::new("test");
        let (tell, told) = channel();
        let say = |n: u32| {
            let tell = tell.clone();
            move || tell.send(n).unwrap()
        };
        worker.run_at(Instant::now() + Duration::from_millis(60), say(3));
        worker.run(say(1));
        worker.run(say(2));
        let all: Vec<u32> = (0..3).map(|_| told.recv_timeout(Duration::from_secs(10)).unwrap()).collect();
        assert_eq!(all, [1, 2, 3]);
    }
}
