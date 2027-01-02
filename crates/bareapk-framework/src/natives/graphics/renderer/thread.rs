//! The thread that draws all windows of an app, so that its main thread can go on.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_os::Os;
use bareapk_vm::{Env, Vm};
use parking_lot::{Condvar, Mutex, MutexGuard};

use super::window::Window;

/// Without a job for this time, more will not come soon.
const PATIENCE: Duration = Duration::from_secs(1);

/// Something to do for a window.
enum Job {
    /// The main thread has prepared a frame.
    Draw(Arc<Window>),
    /// Animations go on.
    Animate(Arc<Window>, i64),
}

/// A window that wants a frame. The times are in nanoseconds.
#[derive(Clone)]
struct Timer {
    window: Weak<Window>,
    /// The beat of the screen that the frame is for.
    tick: i64,
    /// When the thread draws it, unless the app has drawn the window by then.
    start: i64,
}

#[derive(Default)]
struct Queue {
    started: bool,
    /// The session is over, and so is the work of the thread.
    ended: bool,
    frames: VecDeque<Arc<Window>>,
    timers: Vec<Timer>,
    /// The thread draws a frame now.
    draws: bool,
}

/// The thread of a runtime. It starts with the first frame.
#[derive(Default)]
pub(super) struct RenderThread {
    queue: Mutex<Queue>,
    wake: Condvar,
}

pub(super) fn of(env: &Env) -> Arc<RenderThread> {
    let thread = env.vm().extension::<RenderThread>();
    let start = !std::mem::replace(&mut thread.queue.lock().started, true);
    if start {
        if let Some(session) = crate::session::of(env.vm()) {
            let own = Arc::downgrade(&thread);
            session.at_end(move || {
                if let Some(own) = own.upgrade() {
                    own.queue.lock().ended = true;
                    own.wake.notify_all();
                }
            });
        }
        // Ours are common to all drawing, and the app does not see them.
        env.vm().os().await_threads(["hwuiTask0", "hwuiTask1"]);
        let (own, vm) = (thread.clone(), env.vm().clone());
        let made = bareapk_mem::spawn("RenderThread", bareapk_mem::STACK, move || own.run(&vm));
        // Without the thread nothing is drawn. A host that has no thread left cannot run an app at all.
        made.expect("the host refuses a thread for drawing");
    }
    thread
}

impl RenderThread {
    pub fn draw(&self, window: Arc<Window>) {
        self.queue.lock().frames.push_back(window);
        self.wake.notify_all();
    }

    /// Asks for the frame of a beat, which is drawn at `start`. A window has one timer at most.
    pub fn draw_at(&self, window: &Arc<Window>, tick: i64, start: i64) {
        let window = Arc::downgrade(window);
        let mut queue = self.queue.lock();
        queue.timers.retain(|t| !t.window.ptr_eq(&window));
        queue.timers.push(Timer { window, tick, start });
        drop(queue);
        self.wake.notify_all();
    }

    /// If a frame is on its way or will come by itself.
    pub fn is_busy(&self) -> bool {
        let queue = self.queue.lock();
        queue.draws || !queue.frames.is_empty() || queue.timers.iter().any(|t| t.window.strong_count() > 0)
    }

    pub fn forget_timer(&self, window: &Arc<Window>) {
        let own = Arc::downgrade(window);
        self.queue.lock().timers.retain(|t| !t.window.ptr_eq(&own));
    }

    /// Waits for the next job. None is the end of the session. A thread that waits for long keeps nothing.
    fn next(&self, os: &Os) -> Option<Job> {
        let mut queue = self.queue.lock();
        let mut is_tidy = false;
        loop {
            if queue.ended {
                return None;
            }
            if let Some(window) = queue.frames.pop_front() {
                queue.draws = true;
                return Some(Job::Draw(window));
            }
            queue.timers.retain(|t| t.window.strong_count() > 0);
            let first = queue.timers.iter().enumerate().min_by_key(|(_, t)| t.start);
            let Some((index, timer)) = first.map(|(i, t)| (i, t.clone())) else {
                if is_tidy {
                    self.wake.wait(&mut queue);
                } else if self.wake.wait_for(&mut queue, PATIENCE).timed_out() {
                    MutexGuard::unlocked(&mut queue, crate::quiet::tidy_thread);
                    is_tidy = true;
                }
                continue;
            };
            let left = timer.start - os.monotonic_nanos();
            if left > 0 {
                self.wake.wait_for(&mut queue, Duration::from_nanos(left as u64));
                continue;
            }
            queue.timers.swap_remove(index);
            if let Some(window) = timer.window.upgrade() {
                queue.draws = true;
                return Some(Job::Animate(window, timer.tick));
            }
        }
    }

    fn run(&self, vm: &Arc<Vm>) {
        // A runtime that has no place for one more thread is about to end.
        let Ok(env) = vm.attach_java("RenderThread", true) else { return };
        while let Some(job) = env.blocking(|| self.next(vm.os())) {
            env.round(|| {
                let done = match job {
                    Job::Draw(window) => window.finish_frame(&env),
                    Job::Animate(window, nanos) => window.animate(&env, nanos),
                };
                // Callbacks of the app can throw. The next frame does not depend on them.
                env.ignore(done);
            });
            self.queue.lock().draws = false;
        }
    }
}
