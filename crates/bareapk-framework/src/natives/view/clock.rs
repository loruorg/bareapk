//! `DisplayEventReceiver`: tells an app when to draw its next frame.
//!
//! The ticks lie on a grid from the start of the runtime. The thread of the grid sleeps while nobody asks for a tick.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_os::Os;
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use crate::natives::os::looper::{self, GuestCall, Looper};

const SECOND: f64 = 1e9;
const PRIMARY_DISPLAY: i64 = 0;

/// The Rust side of a `DisplayEventReceiver`.
struct Receiver {
    looper: Arc<Looper>,
    /// Weak references of Java to the receiver and to its event data.
    receiver: Global,
    data: Global,
    /// Asked for a tick and has not got it.
    waiting: AtomicBool,
    clock: Arc<Clock>,
}

struct Handle(Arc<Receiver>);

/// The clock of a runtime.
struct Clock {
    os: Arc<Os>,
    /// Nanoseconds between two frames.
    interval: AtomicI64,
    waiting: Mutex<Waiting>,
    asked: Condvar,
}

#[derive(Default)]
struct Waiting {
    receivers: Vec<Weak<Receiver>>,
    /// Functions of guest code, each for the first tick after a time.
    calls: Vec<(i64, Arc<Looper>, MakeCall)>,
    ended: bool,
}

/// Makes the call from the time of the tick, the time between two of them, and the number of the frame.
type MakeCall = Box<dyn FnOnce(i64, i64, i32) -> GuestCall + Send>;

struct Shared(Arc<Clock>);

impl Drop for Shared {
    fn drop(&mut self) {
        self.0.waiting.lock().ended = true;
        self.0.asked.notify_all();
    }
}

impl Clock {
    fn start(os: Arc<Os>, rate: f32) -> Arc<Self> {
        let interval = SECOND / f64::from(rate.clamp(1.0, 1000.0));
        let clock = Arc::new(Self {
            os,
            interval: AtomicI64::new(interval as i64),
            waiting: Mutex::default(),
            asked: Condvar::new(),
        });
        let own = clock.clone();
        // Without the thread no frame is drawn. A host that has no thread left cannot run an app at all.
        let started = bareapk_mem::spawn("vsync", bareapk_mem::STACK, move || own.run());
        started.expect("the host refuses a thread for the clock of the screen");
        clock
    }

    fn run(&self) {
        let mut frame = 0;
        loop {
            {
                let mut waiting = self.waiting.lock();
                while waiting.receivers.is_empty() && waiting.calls.is_empty() && !waiting.ended {
                    self.asked.wait(&mut waiting);
                }
                if waiting.ended {
                    return;
                }
            }
            let interval = self.interval.load(Ordering::Relaxed);
            let now = self.os.monotonic_nanos();
            let tick = (now / interval + 1) * interval;
            std::thread::sleep(Duration::from_nanos((tick - now) as u64));
            frame += 1;
            let (due, calls) = {
                let mut waiting = self.waiting.lock();
                let calls: Vec<_> = waiting.calls.extract_if(.., |(after, ..)| *after <= tick).collect();
                (std::mem::take(&mut waiting.receivers), calls)
            };
            for (_, looper, make) in calls {
                looper.post_call(make(tick, interval, frame));
            }
            for receiver in due.iter().filter_map(Weak::upgrade) {
                let looper = receiver.looper.clone();
                looper.post(move |env| receiver.tick(env, tick, interval, frame));
            }
        }
    }
}

impl Receiver {
    fn tick(&self, env: &Env, time: i64, interval: i64, frame: i32) -> Result<(), Thrown> {
        self.waiting.store(false, Ordering::Release);
        let get = |weak: &Global| env.call::<Ref>(weak.get(env), "get", "()Ljava/lang/Object;", ());
        let (receiver, data) = (get(&self.receiver)?, get(&self.data)?);
        if receiver.is_null() {
            return Ok(());
        }
        if !data.is_null() {
            fill(env, data, time, interval, frame)?;
        }
        env.call(receiver, "dispatchVsync", "(JJI)V", (time, PRIMARY_DISPLAY, frame))
    }
}

/// Writes when the next frames will be on the screen.
fn fill(env: &Env, data: Ref, time: i64, interval: i64, frame: i32) -> Result<(), Thrown> {
    env.set_field(data, "frameInterval", interval)?;
    env.set_field(data, "preferredFrameTimelineIndex", 0)?;
    let lines = env.elements::<Ref>(env.field(data, "frameTimelines")?)?;
    // One timeline is enough. The field is missing in versions that always expect all of them.
    crate::java::set_known(env, data, "frameTimelinesLength", 1)?;
    for (n, line) in lines.iter().enumerate().filter(|(_, line)| !line.is_null()) {
        let shown = time + interval * (n as i64 + 2);
        env.set_field(line, "vsyncId", i64::from(frame) + n as i64)?;
        env.set_field(line, "expectedPresentationTime", shown)?;
        env.set_field(line, "deadline", shown - interval)?;
    }
    Ok(())
}

fn clock(vm: &Vm) -> Arc<Clock> {
    let rate = || crate::session::of(vm).map_or(60.0, |s| s.device.state().display.refresh_rate);
    let os = vm.os().clone();
    vm.extension_or(|| Shared(Clock::start(os, rate()))).0.clone()
}

/// If somebody has asked for a tick that has not come yet.
pub(crate) fn is_awaited(vm: &Vm) -> bool {
    let clock = clock(vm);
    let waiting = clock.waiting.lock();
    !waiting.receivers.is_empty() || !waiting.calls.is_empty()
}

/// Runs a function of guest code on the thread of a looper at the next tick, or at the first one after a delay.
pub(crate) fn call_at_frame(
    vm: &Vm,
    delay_ms: u64,
    looper: Arc<Looper>,
    make: impl FnOnce(i64, i64, i32) -> GuestCall + Send + 'static,
) {
    let clock = clock(vm);
    let after = clock.os.monotonic_nanos() + delay_ms.min(1 << 32) as i64 * 1_000_000;
    clock.waiting.lock().calls.push((after, looper, Box::new(make)));
    clock.asked.notify_all();
}

fn init(
    env: &Env,
    receiver: Ref,
    data: Ref,
    queue: Ref,
    _source: i32,
    _events: i32,
    _layer: i64,
) -> Result<Peer<Handle>, Thrown> {
    let receiver = Arc::new(Receiver {
        looper: looper::of_queue(env, queue)?,
        receiver: env.global(receiver),
        data: env.global(data),
        waiting: AtomicBool::new(false),
        clock: clock(env.vm()),
    });
    Ok(Peer::new(env, Handle(receiver)))
}

fn schedule(_: &Env, handle: Peer<Handle>) {
    let receiver = &handle.0;
    if !receiver.waiting.swap(true, Ordering::AcqRel) {
        receiver.clock.waiting.lock().receivers.push(Arc::downgrade(receiver));
        receiver.clock.asked.notify_all();
    }
}

fn latest(env: &Env, handle: Peer<Handle>) -> Result<Ref, Thrown> {
    let clock = &handle.0.clock;
    let interval = clock.interval.load(Ordering::Relaxed);
    let time = clock.os.monotonic_nanos() / interval * interval;
    let out = env.new_object("android/view/DisplayEventReceiver$VsyncEventData", "()V", ())?;
    fill(env, out, time, interval, 0)?;
    Ok(out)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/view/DisplayEventReceiver")
        .method(
            "nativeInit",
            "(Ljava/lang/ref/WeakReference;Ljava/lang/ref/WeakReference;Landroid/os/MessageQueue;IIJ)J",
            init,
        )
        .method("nativeGetDisplayEventReceiverFinalizer", "()J", |env: &Env| Peer::<Handle>::finalizer(env))
        .method("nativeScheduleVsync", "(J)V", schedule)
        .method(
            "nativeGetLatestVsyncEventData",
            "(J)Landroid/view/DisplayEventReceiver$VsyncEventData;",
            latest,
        );
}
