//! How long frames take, for `FrameMetrics`.

use std::collections::VecDeque;

use bareapk_os::Os;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use crate::natives::view::clock;

/// Numbers that the main thread has written.
const FROM_APP: usize = 12;
const COUNT: usize = 23;
/// Places of the times that the drawing thread adds, in nanoseconds.
const SYNC: std::ops::RangeInclusive<usize> = 12..=13;
const DRAW: usize = 14;
const SWAP: usize = 15;
const FRAME_DONE: usize = 16;
/// The work for which a phone has a graphics card: the pixels.
const PIXELS_DONE: usize = 19;
const SHOWN: std::ops::RangeInclusive<usize> = 20..=21;
const PIXELS_BEGIN: usize = 22;
/// Frames that an observer may be late.
const MOST: usize = 10;

/// The times of one frame, in the order of `FrameInfo`.
#[derive(Clone)]
pub(super) struct Times([i64; COUNT]);

impl Times {
    pub fn new(env: &Env, from_app: &[i64]) -> Self {
        let mut all = [0; COUNT];
        for (to, from) in all[..FROM_APP].iter_mut().zip(from_app) {
            *to = *from;
        }
        all[SYNC].fill(env.vm().os().monotonic_nanos());
        Self(all)
    }

    /// Those of a frame that the drawing thread makes alone, for animations. The app has spent no time on it.
    pub fn of_animation(env: &Env, tick: i64) -> Self {
        const FLAGS: usize = 0;
        const FROM_DRAWING_THREAD: i64 = 1 << 1;
        const FRAME_ID: usize = 1;
        const INPUT_ID: usize = 4;
        const DEADLINE: usize = 9;
        const INTERVAL: usize = 11;
        let interval = clock::interval(env.vm());
        let mut times = [tick; FROM_APP];
        times[FLAGS] = FROM_DRAWING_THREAD;
        (times[FRAME_ID], times[INPUT_ID]) = (0, 0);
        (times[DEADLINE], times[INTERVAL]) = (tick + interval, interval);
        Self::new(env, &times)
    }

    pub fn drawing(&mut self, env: &Env) {
        self.0[DRAW] = env.vm().os().monotonic_nanos();
    }

    /// All commands are there. On a phone the card draws now, while the frame goes to the screen.
    pub fn begin_pixels(&mut self, os: &Os) {
        let now = os.monotonic_nanos();
        (self.0[PIXELS_BEGIN], self.0[SWAP]) = (now, now);
    }

    pub fn end_pixels(&mut self, os: &Os) {
        self.0[PIXELS_DONE] = os.monotonic_nanos();
    }

    pub fn shown(&mut self, os: &Os) {
        let now = os.monotonic_nanos();
        self.0[FRAME_DONE] = now;
        self.0[SHOWN].fill(now);
    }
}

/// `HardwareRendererObserver`.
pub(super) struct Observer {
    /// A weak reference to the object of Java.
    listener: Global,
    waiting: Mutex<(VecDeque<Times>, i32)>,
}

impl Observer {
    pub fn new(listener: Global) -> Self {
        Self { listener, waiting: Mutex::default() }
    }

    pub fn tell(&self, env: &Env, times: &Times) -> Result<(), Thrown> {
        {
            let (waiting, lost) = &mut *self.waiting.lock();
            if waiting.len() == MOST {
                *lost += 1;
                return Ok(());
            }
            waiting.push_back(times.clone());
        }
        const CLASS: &str = "android/graphics/HardwareRendererObserver";
        env.call_static::<bool>(
            CLASS,
            "invokeDataAvailable",
            "(Ljava/lang/ref/WeakReference;)Z",
            (self.listener.get(env),),
        )?;
        Ok(())
    }

    /// Copies the oldest frame. Returns how many frames were lost before it, or -1 when none waits.
    pub fn next(&self, env: &Env, to: Ref) -> Result<i32, Thrown> {
        let (times, lost) = {
            let (waiting, lost) = &mut *self.waiting.lock();
            let Some(times) = waiting.pop_front() else { return Ok(-1) };
            (times, std::mem::take(lost))
        };
        let to = env.elements::<i64>(to)?;
        let count = to.len().min(COUNT);
        to.write(0, &times.0[..count]);
        Ok(lost)
    }
}
