//! A thread of the runtime that does work in its order and goes away when there is none for a while.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_vm::{Env, Vm};
use parking_lot::{Condvar, Mutex};

const REST: Duration = Duration::from_secs(5);

type Work = Box<dyn FnOnce(&Env) + Send>;

#[derive(Default)]
struct Queue {
    work: VecDeque<Work>,
    has_thread: bool,
}

pub(crate) struct Worker {
    name: &'static str,
    vm: Weak<Vm>,
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Worker {
    pub fn new(vm: &Arc<Vm>, name: &'static str) -> Self {
        Self { name, vm: Arc::downgrade(vm), queue: Arc::default() }
    }

    pub fn run(&self, work: impl FnOnce(&Env) + Send + 'static) {
        let mut queue = self.queue.0.lock();
        queue.work.push_back(Box::new(work));
        self.queue.1.notify_one();
        if queue.has_thread {
            return;
        }
        let Some(vm) = self.vm.upgrade() else { return };
        let (name, own) = (self.name, self.queue.clone());
        let thread = std::thread::Builder::new().name(name.into()).stack_size(4 << 20);
        queue.has_thread = thread.spawn(move || serve(&vm, name, &own)).is_ok();
    }
}

fn serve(vm: &Arc<Vm>, name: &str, (queue, more): &(Mutex<Queue>, Condvar)) {
    let Ok(env) = vm.attach_java(name, true) else {
        queue.lock().has_thread = false;
        return;
    };
    loop {
        let next = env.blocking(|| {
            let mut own = queue.lock();
            loop {
                if let Some(work) = own.work.pop_front() {
                    return Some(work);
                }
                if more.wait_for(&mut own, REST).timed_out() && own.work.is_empty() {
                    own.has_thread = false;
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
