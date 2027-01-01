//! What players and recorders share: their state, the queue of buffers, and the news that they have for the app.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use bareapk_native::Thread;
use parking_lot::{Condvar, Mutex, MutexGuard};

use super::super::Busy;
use super::{Call, Method, result};

/// `SL_PLAYSTATE_*` and `SL_RECORDSTATE_*`.
pub(super) const STOPPED: u32 = 1;
pub(super) const PAUSED: u32 = 2;
pub(super) const RUNNING: u32 = 3;

/// `SL_PLAYEVENT_*` and `SL_RECORDEVENT_*`. The first one is the end of a file, or the limit of a recording.
pub(super) const AT_END: u32 = 1;
const AT_MARKER: u32 = 2;
const AT_PERIOD: u32 = 4;
const MOVING: u32 = 8;

/// How often a position is looked at for the app.
const LOOK: Duration = Duration::from_millis(10);

/// A function of the app: the interface that it belongs to, its address, and a word for it.
type Callback = (u64, u64, u64);

pub(super) struct Buffer {
    pub at: u64,
    pub size: usize,
    /// When the app has given it.
    pub since: Instant,
}

pub(super) struct State {
    pub mode: u32,
    pub ended: bool,
    /// A thread does the work and calls the app.
    pub worker: bool,
    pub buffers: VecDeque<Buffer>,
    /// Bytes of the first buffer that are done.
    pub done: usize,
    /// Buffers that are done.
    index: u32,
    on_buffer: Option<Callback>,
    on_event: Option<Callback>,
    mask: u32,
    /// Events that the app does not know yet.
    pending: u32,
    /// The app knows that there is nothing left.
    dry: bool,
    marker: Option<u32>,
    period: u32,
    next: u32,
    last: u32,
}

pub(super) struct Transport {
    /// Most buffers that can wait.
    capacity: usize,
    state: Mutex<State>,
    pub changed: Condvar,
    pub busy: Busy,
}

type Guard<'a> = MutexGuard<'a, State>;

impl State {
    /// Remembers an event if the app wants to hear of it.
    pub fn tell(&mut self, event: u32) {
        self.pending |= event & self.mask;
    }

    /// Tells the app one time that there is nothing left. False when it knows.
    pub fn run_dry(&mut self) -> bool {
        let first = !std::mem::replace(&mut self.dry, true);
        if first {
            self.tell(AT_END);
        }
        first
    }

    /// Looks whether a place that the app waits for was passed. `now` is in milliseconds.
    pub fn look(&mut self, now: u32) {
        if self.marker.is_some_and(|m| self.last < m && now >= m) {
            self.tell(AT_MARKER);
        }
        if self.period > 0 && now >= self.next {
            self.tell(AT_PERIOD);
            self.next = now - now % self.period + self.period;
        }
        self.last = now;
    }

    /// Starts to count from a place.
    pub fn count_from(&mut self, now: u32) {
        self.last = now;
        self.next = if self.period > 0 { now - now % self.period + self.period } else { 0 };
    }

    pub fn start(&mut self) {
        self.dry = false;
        self.tell(MOVING);
    }

    /// How long a thread may sleep.
    pub fn patience(&self) -> Duration {
        let looks = self.mode == RUNNING && self.mask & (AT_MARKER | AT_PERIOD) != 0;
        if looks { LOOK } else { Duration::from_secs(3600) }
    }

    /// Somebody wants to hear of events.
    pub fn has_listener(&self) -> bool {
        self.on_event.is_some() && self.mask != 0
    }
}

impl Transport {
    pub fn new(capacity: usize) -> Transport {
        let state = State {
            mode: STOPPED,
            ended: false,
            worker: false,
            buffers: VecDeque::new(),
            done: 0,
            index: 0,
            on_buffer: None,
            on_event: None,
            mask: 0,
            pending: 0,
            dry: false,
            marker: None,
            period: 0,
            next: 0,
            last: 0,
        };
        Transport { capacity, state: Mutex::new(state), changed: Condvar::new(), busy: Busy::default() }
    }

    pub fn state(&self) -> Guard<'_> {
        self.state.lock()
    }

    /// Calls the app without the lock. `None` when the thread must end.
    pub fn call<'a>(&'a self, s: Guard<'a>, t: &mut Thread, f: Callback, more: &[u64]) -> Option<Guard<'a>> {
        drop(s);
        self.busy.call(t, f.1, &[&[f.0, f.2], more].concat())?;
        Some(self.state()).filter(|s| !s.ended)
    }

    /// Tells the app everything that has happened.
    pub fn tell_all<'a>(&'a self, mut s: Guard<'a>, t: &mut Thread) -> Option<Guard<'a>> {
        while s.pending != 0 {
            let event = 1 << s.pending.trailing_zeros();
            s.pending &= !event;
            if let Some(f) = s.on_event {
                s = self.call(s, t, f, &[event.into()])?;
            }
        }
        Some(s)
    }

    /// Gives the first buffer back to the app.
    pub fn finish<'a>(&'a self, mut s: Guard<'a>, t: &mut Thread) -> Option<Guard<'a>> {
        s.buffers.pop_front();
        s.done = 0;
        s.index = s.index.wrapping_add(1);
        s.dry = false;
        match s.on_buffer {
            Some(f) => self.call(s, t, f, &[]),
            None => Some(s),
        }
    }

    pub fn clear(&self) {
        let mut s = self.state.lock();
        s.buffers.clear();
        (s.done, s.index) = (0, 0);
    }
}

/// Does something with the state of the player or the recorder.
fn with(c: &Call, f: impl FnOnce(&Call, &mut State) -> u32) -> u32 {
    let Some(sound) = c.sound() else { return result::PARAMETER_INVALID };
    let mut s = sound.transport.state();
    let result = f(c, &mut s);
    drop(s);
    // A thread that sleeps may have to look more often now.
    sound.transport.changed.notify_all();
    result
}

/// The function of the app in the first arguments.
fn callback(c: &Call) -> Option<Callback> {
    Some((c.interface(), c.argument(0), c.argument(1))).filter(|f| f.1 != 0)
}

type Methods<const N: usize> = [(&'static str, Option<Method>); N];

/// The functions that the interfaces for playing and recording end with.
pub(super) const EVENTS: Methods<8> = [
    (
        "RegisterCallback",
        Some(|c| {
            with(c, |c, s| {
                s.on_event = callback(c);
                result::SUCCESS
            });
            c.sound().map_or(result::PARAMETER_INVALID, |s| s.work(c))
        }),
    ),
    (
        "SetCallbackEventsMask",
        Some(|c| {
            with(c, |c, s| {
                s.mask = c.argument(0) as u32;
                result::SUCCESS
            });
            c.sound().map_or(result::PARAMETER_INVALID, |s| s.work(c))
        }),
    ),
    ("GetCallbackEventsMask", Some(|c| with(c, |c, s| c.give(0, s.mask)))),
    (
        "SetMarkerPosition",
        Some(|c| {
            with(c, |c, s| {
                s.marker = Some(c.argument(0) as u32);
                result::SUCCESS
            })
        }),
    ),
    (
        "ClearMarkerPosition",
        Some(|c| {
            with(c, |_, s| {
                s.marker = None;
                result::SUCCESS
            })
        }),
    ),
    (
        "GetMarkerPosition",
        Some(|c| {
            with(c, |c, s| match s.marker {
                Some(m) => c.give(0, m),
                None => result::PRECONDITIONS_VIOLATED,
            })
        }),
    ),
    (
        "SetPositionUpdatePeriod",
        Some(|c| {
            with(c, |c, s| {
                s.period = c.argument(0) as u32;
                let last = s.last;
                s.count_from(last);
                if s.period == 0 { result::PARAMETER_INVALID } else { result::SUCCESS }
            })
        }),
    ),
    ("GetPositionUpdatePeriod", Some(|c| with(c, |c, s| c.give(0, s.period)))),
];

/// The functions of both kinds of buffer queues.
pub(super) const QUEUE: Methods<4> = [
    (
        "Enqueue",
        Some(|c| {
            let Some(sound) = c.sound() else { return result::PARAMETER_INVALID };
            let (at, size) = (c.argument(0), c.argument(1) as u32 as usize);
            if at == 0 || size == 0 {
                return result::PARAMETER_INVALID;
            }
            let mut s = sound.transport.state();
            if s.buffers.len() >= sound.transport.capacity {
                return result::BUFFER_INSUFFICIENT;
            }
            s.buffers.push_back(Buffer { at, size, since: Instant::now() });
            drop(s);
            sound.transport.changed.notify_all();
            result::SUCCESS
        }),
    ),
    (
        "Clear",
        Some(|c| {
            let Some(sound) = c.sound() else { return result::PARAMETER_INVALID };
            sound.clear();
            result::SUCCESS
        }),
    ),
    ("GetState", Some(|c| with(c, |c, s| c.give(0, [s.buffers.len() as u32, s.index])))),
    (
        "RegisterCallback",
        Some(|c| {
            with(c, |c, s| {
                // An app that changes it while the sound plays would lose a buffer.
                if s.mode != STOPPED {
                    return result::PRECONDITIONS_VIOLATED;
                }
                s.on_buffer = callback(c);
                result::SUCCESS
            })
        }),
    ),
];
