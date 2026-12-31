//! `ALooper` and `AChoreographer`: waiting for descriptors and for the next frame.

use std::cell::RefCell;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_native::{Argument, Exit, Thread, user};

use super::{Answer, FAILED, Guest, Library};
use crate::code::{GuestCall, GuestWatch};
use crate::natives::os::looper::{Looper, Work};
use crate::natives::view::clock;

/// Results of a poll without a descriptor.
const WAKE: i32 = -1;
const CALLBACK: i32 = -2;
const TIMEOUT: i32 = -3;
const ERROR: i32 = -4;

fn call(t: &mut Thread, call: GuestCall) -> Result<u64, Exit> {
    let result = t.call(call.function, &call.arguments);
    if let Some(after) = call.after {
        after();
    }
    result
}

fn of_thread(g: &Guest) -> Option<Arc<Looper>> {
    Looper::of_this_thread(&*g.vm()?)
}

fn write_out(t: &Thread, fd: i32, events: i32, data: u64) {
    let out = [t.argument(1), t.argument(2)];
    for (at, v) in out.into_iter().zip([fd, events]).filter(|(at, _)| *at != 0) {
        // A wrong address changes nothing. The result of the function is still right.
        let _ = user::write(at, v);
    }
    if t.argument(3) != 0 {
        let _ = t.write_address(t.argument(3), data);
    }
}

/// Waits once. The answers of descriptors without a function come one by one.
fn poll(t: &mut Thread, looper: &Looper, timeout: Option<Duration>) -> Result<i32, Exit> {
    let answer = |t: &mut Thread| {
        let (fd, events, watch) = looper.answers.lock().pop_front()?;
        write_out(t, fd, events, watch.data);
        Some(watch.ident)
    };
    if let Some(ident) = answer(t) {
        return Ok(ident);
    }
    write_out(t, 0, 0, 0);
    let found = looper.wait(timeout, |wait| wait());
    let woken = found.woken;
    let mut quiet = !woken;
    // Java listeners belong to loopers that Java code polls.
    let (_, mut called) = looper.dispatch(found, |c| call(t, c))?;
    for work in looper.take_work() {
        quiet = false;
        match work {
            Work::Guest(c) => {
                called = true;
                call(t, c)?;
            }
            Work::Java(work) => {
                // An exception stays pending for the guest, as after each call of a Java method.
                t.java(|java| work(java.env).err());
            }
        }
    }
    if let Some(ident) = answer(t) {
        return Ok(ident);
    }
    Ok(if called {
        CALLBACK
    } else if quiet {
        TIMEOUT
    } else {
        WAKE
    })
}

fn time_limit(ms: i32) -> Option<Duration> {
    (ms >= 0).then(|| Duration::from_millis(ms as u64))
}

fn poll_once(g: &Guest, t: &mut Thread) -> Answer {
    let Some(looper) = of_thread(g) else { return Ok(ERROR as u64) };
    let limit = time_limit(t.argument(0) as i32);
    Ok(poll(t, &looper, limit)? as u64)
}

fn poll_all(g: &Guest, t: &mut Thread) -> Answer {
    let Some(looper) = of_thread(g) else { return Ok(ERROR as u64) };
    let end = time_limit(t.argument(0) as i32).map(|d| Instant::now() + d);
    loop {
        let left = end.map(|e| e.saturating_duration_since(Instant::now()));
        match poll(t, &looper, left)? {
            CALLBACK if left.is_none_or(|l| !l.is_zero()) => {}
            result => return Ok(result as u64),
        }
    }
}

fn prepare(g: &Guest, t: &mut Thread) -> Answer {
    let looper = g.vm().and_then(|vm| Looper::of_thread_in(&vm, t.os()).ok());
    Ok(looper.map_or(0, |l| name(g, l)))
}

/// A looper that guest code of this thread has the name of. It must not live longer than the thread.
struct Own {
    guest: Weak<Guest>,
    looper: Arc<Looper>,
    name: u64,
}

impl Drop for Own {
    fn drop(&mut self) {
        if let Some(guest) = self.guest.upgrade() {
            guest.loopers.release(self.name);
        }
    }
}

thread_local! {
    static OWN: RefCell<Option<Own>> = const { RefCell::new(None) };
}

/// The name of the looper of the calling thread.
fn name(g: &Guest, looper: Arc<Looper>) -> u64 {
    OWN.with_borrow_mut(|own| match own {
        Some(own) if Arc::ptr_eq(&own.looper, &looper) => own.name,
        _ => {
            let name = g.loopers.lend(looper.clone());
            *own = Some(Own { guest: g.me.clone(), looper, name });
            name
        }
    })
}

fn add(g: &Guest, t: &mut Thread) -> Answer {
    let Some(looper) = g.loopers.get(t.argument(0)) else { return Ok(FAILED) };
    let (fd, function) = (t.argument(1) as i32, t.argument(4));
    let ident = if function == 0 { t.argument(2) as i32 } else { CALLBACK };
    if function == 0 && ident < 0 {
        return Ok(FAILED);
    }
    let watch = GuestWatch { ident, events: t.argument(3) as i32, function, data: t.argument(5) };
    let done = looper.watch_for_guest(fd, watch).is_ok();
    // Its thread may sleep, and must see the change.
    looper.wake();
    Ok(if done { 1 } else { FAILED })
}

fn remove(g: &Guest, t: &mut Thread) -> Answer {
    let Some(looper) = g.loopers.get(t.argument(0)) else { return Ok(FAILED) };
    let known = looper.forget(t.argument(1) as i32);
    looper.wake();
    Ok(known.map_or(FAILED, u64::from))
}

// The choreographer. There is one for each looper, so the looper is its name.

fn instance(g: &Guest, _: &mut Thread) -> Answer {
    Ok(of_thread(g).map_or(0, |l| name(g, l)))
}

/// What the function of a frame gets as its first argument.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    /// The time as a `long`.
    Time,
    /// The time as an `int64_t`.
    LongTime,
    /// The address of a record that the functions below read.
    Record,
}

fn post_frame(g: &Guest, t: &mut Thread, delay_ms: u64, kind: Frame) -> Answer {
    let (Some(looper), Some(vm)) = (g.loopers.get(t.argument(0)), g.vm()) else { return Ok(0) };
    let (function, data) = (t.argument(1), t.argument(2).into());
    let record = if kind == Frame::Record { t.lend(vec![0; RECORD]).ok() } else { None };
    clock::call_at_frame(&vm, delay_ms, looper, move |time, interval, frame| {
        let first = match (&record, kind) {
            (Some(record), _) => {
                // The memory is there as long as the loan is.
                let _ = user::write(record.address(), [time, interval, i64::from(frame)]);
                Argument::Word(record.address())
            }
            (None, Frame::LongTime) => Argument::Long(time as u64),
            (None, _) => Argument::Word(time as u64),
        };
        GuestCall { function, arguments: vec![first, data], after: Some(Box::new(move || drop(record))) }
    });
    Ok(0)
}

/// Bytes of a record: the time, the length of a frame and its number.
const RECORD: usize = 24;

fn record(t: &Thread) -> [i64; 3] {
    user::read(t.argument(0)).unwrap_or_default()
}

/// How many frames ahead a timeline ends.
const SHOWN_AFTER: i64 = 2;

fn timeline(t: &Thread, ahead: i64) -> Answer {
    let [time, interval, _] = record(t);
    Ok((time + interval * (t.argument(1) as i64 + ahead)) as u64)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ALooper_forThread", instance),
        ("ALooper_prepare", prepare),
        ("ALooper_acquire", |g, t| Ok(g.loopers.acquire(t.argument(0)) as u64)),
        ("ALooper_release", |g, t| Ok(g.loopers.release(t.argument(0)) as u64)),
        ("ALooper_pollOnce", poll_once),
        ("ALooper_pollAll", poll_all),
        ("ALooper_wake", |g, t| {
            if let Some(looper) = g.loopers.get(t.argument(0)) {
                looper.wake();
            }
            Ok(0)
        }),
        ("ALooper_addFd", add),
        ("ALooper_removeFd", remove),
        ("AChoreographer_getInstance", instance),
        ("AChoreographer_postFrameCallback", |g, t| post_frame(g, t, 0, Frame::Time)),
        ("AChoreographer_postFrameCallback64", |g, t| post_frame(g, t, 0, Frame::LongTime)),
        ("AChoreographer_postFrameCallbackDelayed", |g, t| {
            let delay = t.argument(3);
            post_frame(g, t, delay, Frame::Time)
        }),
        ("AChoreographer_postFrameCallbackDelayed64", |g, t| {
            let delay = t.argument(3) as u32;
            post_frame(g, t, delay.into(), Frame::LongTime)
        }),
        ("AChoreographer_postVsyncCallback", |g, t| post_frame(g, t, 0, Frame::Record)),
        ("AChoreographer_registerRefreshRateCallback", |g, t| {
            // The rate never changes, and the first call tells it.
            let session = g.vm().and_then(|vm| crate::session::of(&vm));
            let rate = session.map_or(60.0, |s| s.device.state().display.refresh_rate);
            let period = (1e9 / f64::from(rate)) as u64;
            let (function, data) = (t.argument(1), t.argument(2).into());
            if let Some(looper) = g.loopers.get(t.argument(0)) {
                looper.post_call(GuestCall {
                    function,
                    arguments: vec![Argument::Long(period), data],
                    after: None,
                });
            }
            Ok(0)
        }),
        ("AChoreographer_unregisterRefreshRateCallback", |_, _| Ok(0)),
        ("AChoreographerFrameCallbackData_getFrameTimeNanos", |_, t| Ok(record(t)[0] as u64)),
        ("AChoreographerFrameCallbackData_getFrameTimelinesLength", |_, _| Ok(1)),
        ("AChoreographerFrameCallbackData_getPreferredFrameTimelineIndex", |_, _| Ok(0)),
        ("AChoreographerFrameCallbackData_getFrameTimelineVsyncId", |_, t| {
            Ok((record(t)[2] + t.argument(1) as i64) as u64)
        }),
        ("AChoreographerFrameCallbackData_getFrameTimelineExpectedPresentationTimeNanos", |_, t| {
            timeline(t, SHOWN_AFTER)
        }),
        ("AChoreographerFrameCallbackData_getFrameTimelineDeadlineNanos", |_, t| {
            timeline(t, SHOWN_AFTER - 1)
        }),
    ])
}
