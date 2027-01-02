//! A thread of the runtime that does work in its order and goes away when there is none for a while.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_vm::{Env, Vm};
use parking_lot::{Condvar, Mutex};

use crate::session;

const REST: Duration = Duration::from_secs(5);

type Work = Box<dyn FnOnce(&Env) + Send>;

struct Queue {
    /// None after the end of the session.
    work: Option<VecDeque<Work>>,
    has_thread: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    more: Condvar,
}

impl Shared {
    /// Drops the work that waits, and all that comes later. Such work can have the owner of the worker, and both would keep each other for
    /// ever. The thread ends with what it does now.
    fn close(&self) {
        // The work goes after the lock is free again, because it can end other things.
        let _rest = self.queue.lock().work.take();
        self.more.notify_all();
    }
}

pub(crate) struct Worker {
    name: &'static str,
    vm: Weak<Vm>,
    shared: Arc<Shared>,
}

impl Worker {
    pub fn new(vm: &Arc<Vm>, name: &'static str) -> Self {
        let queue = Mutex::new(Queue { work: Some(VecDeque::new()), has_thread: false });
        let shared = Arc::new(Shared { queue, more: Condvar::new() });
        if let Some(session) = session::of(vm) {
            let own = Arc::downgrade(&shared);
            session.at_end(move || {
                if let Some(own) = own.upgrade() {
                    own.close();
                }
            });
        }
        Self { name, vm: Arc::downgrade(vm), shared }
    }

    pub fn run(&self, work: impl FnOnce(&Env) + Send + 'static) {
        let mut queue = self.shared.queue.lock();
        let Some(waiting) = &mut queue.work else {
            // Dropped without the lock, as all work.
            drop(queue);
            return;
        };
        waiting.push_back(Box::new(work));
        self.shared.more.notify_one();
        if queue.has_thread {
            return;
        }
        let Some(vm) = self.vm.upgrade() else { return };
        let (name, own) = (self.name, self.shared.clone());
        let thread = std::thread::Builder::new().name(name.into()).stack_size(4 << 20);
        queue.has_thread = thread.spawn(move || serve(&vm, name, &own)).is_ok();
    }
}

fn serve(vm: &Arc<Vm>, name: &str, shared: &Shared) {
    let Ok(env) = vm.attach_java(name, true) else {
        shared.queue.lock().has_thread = false;
        return;
    };
    loop {
        let next = env.blocking(|| {
            let mut queue = shared.queue.lock();
            loop {
                let Some(work) = queue.work.as_mut().map(VecDeque::pop_front) else {
                    queue.has_thread = false;
                    return None;
                };
                if work.is_some() {
                    return work;
                }
                let is_late = shared.more.wait_for(&mut queue, REST).timed_out();
                if is_late && queue.work.as_ref().is_none_or(VecDeque::is_empty) {
                    queue.has_thread = false;
                    return None;
                }
            }
        });
        match next {
            Some(work) => env.round(|| work(&env)),
            None => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    /// What stands for the owner of a worker, as the pages do.
    struct Owner(Worker);

    #[test]
    fn work_that_waits_ends_with_the_session() {
        let Some(env) = crate::tests::runtime() else { return };
        let owner = Arc::new(Owner(Worker::new(env.vm(), "test")));
        let (life, session) = (Arc::downgrade(&owner), session::session(&env));
        let (begin, begun) = channel();
        let (go_on, waits) = channel::<()>();
        owner.0.run(move |env| {
            begin.send(()).unwrap();
            let _ = env.blocking(|| waits.recv());
        });
        begun.recv_timeout(Duration::from_secs(30)).unwrap();
        // The thread is busy, so this one waits, and has its own worker.
        let own = owner.clone();
        owner.0.run(move |_| drop(own));
        drop(owner);
        assert!(life.upgrade().is_some());
        session.retire();
        assert!(life.upgrade().is_none());
        drop(go_on);
    }
}
