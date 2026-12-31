//! One sound that plays: a buffer that somebody fills while it plays, or a whole clip that is there from the start.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use super::effects::{Chain, Effects};
use super::resample::{Frame, Resampler};
use super::shape::Shaper;
use super::stretch::Stretch;
use super::{RATE, Shared};
use crate::pcm::{Sample, two_channels};

/// A track that gets nothing for this long sleeps until the next write.
const PATIENCE: Duration = Duration::from_secs(1);
/// Sound that an app may give beside its buffer while the track plays, in milliseconds: at first, and when it was late.
const SPARE: (u32, u32) = (20, 80);
/// A sound that begins with less than half of its buffer waits so long for more.
const BEGIN: Duration = Duration::from_millis(20);
/// A silence of this length is a gap in the sound. After a longer one another sound begins.
const GAP: Duration = Duration::from_millis(200);

/// The sound of a track.
#[derive(Clone, Debug)]
pub struct Format {
    pub rate: u32,
    /// Mask with the places of the channels, as in [`crate::pcm::place`].
    pub places: u32,
    pub sample: Sample,
}

impl Format {
    pub fn channels(&self) -> usize {
        self.places.count_ones().max(1) as usize
    }

    /// Bytes of one frame, which has a sample for each channel.
    pub fn frame_size(&self) -> usize {
        self.channels() * self.sample.size()
    }
}

/// What a track reports while it plays, from the thread that mixes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The position has reached the marker.
    Marker,
    /// Another period has played.
    Period,
    /// A clip is over, or everything has played after a stop.
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Stopped,
    Playing,
    Paused,
    /// Stopped by the app, with sound left in the buffer.
    Draining,
    /// A clip has played to its end.
    Over,
}

#[cfg(test)]
impl Status {
    /// The status of a track that plays without the thread of its mixer.
    pub(super) fn for_test() -> Status {
        Status::Playing
    }
}

enum Data {
    /// A ring. It gets its memory with the first write.
    Stream(Vec<u8>),
    Clip(Arc<[u8]>),
}

/// The bytes of a track and the place in them.
struct Source {
    data: Data,
    sample: Sample,
    size: usize,
    /// How loud each channel is on both sides.
    sides: Vec<[f32; 2]>,
    capacity: usize,
    /// Frames since the start. Their place in the ring is the rest of a division.
    read: u64,
    written: u64,
    /// Start, end and number of repeats that are left. -1 repeats without end.
    turns: (u64, u64, i32),
}

impl Source {
    fn ready(&self) -> usize {
        (self.written - self.read) as usize
    }

    #[inline]
    fn next(&mut self) -> Option<Frame> {
        if self.turns.2 != 0 && self.read >= self.turns.1 {
            self.read = self.turns.0;
            if self.turns.2 > 0 {
                self.turns.2 -= 1;
            }
        }
        if self.read >= self.written {
            return None;
        }
        let bytes: &[u8] = match &self.data {
            Data::Stream(ring) => ring,
            Data::Clip(all) => all,
        };
        let at = (self.read % self.capacity as u64) as usize * self.size;
        let frame = bytes.get(at..at + self.size)?;
        self.read += 1;
        let mut out = [0.0; 2];
        for (b, side) in frame.chunks_exact(self.sample.size()).zip(&self.sides) {
            let v = self.sample.read(b);
            out[0] += v * side[0];
            out[1] += v * side[1];
        }
        Some(out)
    }

    fn put(&mut self, bytes: &[u8]) {
        let (size, capacity) = (self.size, self.capacity);
        let Data::Stream(ring) = &mut self.data else { return };
        if ring.is_empty() {
            ring.resize(capacity * size, 0);
        }
        let at = (self.written % capacity as u64) as usize * size;
        let first = bytes.len().min(ring.len() - at);
        ring[at..at + first].copy_from_slice(&bytes[..first]);
        ring[..bytes.len() - first].copy_from_slice(&bytes[first..]);
        self.written += (bytes.len() / size) as u64;
    }
}

pub(super) struct State {
    pub(super) status: Status,
    source: Source,
    resampler: Resampler,
    /// Made when the speed changes without the pitch.
    stretch: Option<Box<Stretch>>,
    rate: u32,
    speed: f32,
    pitch: f32,
    volume: [f32; 2],
    /// Made when an effect belongs to the session.
    chain: Option<Box<Chain>>,
    /// Where a part of the sound goes too, and how much of it.
    send: Option<(Arc<Effects>, Box<Chain>)>,
    send_level: f32,
    /// Curves for the volume, with their numbers.
    shapers: Vec<(i32, Shaper)>,
    /// Volume at the end of the last block, from which the next one starts, so that a change makes no noise.
    heard: [f32; 2],
    /// Frames of the buffer of the app.
    capacity: usize,
    /// Frames of the buffer that a writer may fill.
    limit: usize,
    /// Frames beside the buffer. An app that was late once may be late again, and then this grows.
    pub(super) spare: usize,
    /// The app has filled at least the half of its room since it was late.
    is_ahead: bool,
    /// Frames that must be there before the sound begins.
    threshold: usize,
    /// The sound begins with less than the threshold after a short time.
    begins_soon: bool,
    /// Since when there are frames for a sound that has not begun.
    waits: Option<Instant>,
    started: bool,
    /// Old frames that have played since the last start.
    played: u64,
    marker: Option<u64>,
    period: u64,
    next_period: u64,
    /// Since when there is nothing to play.
    pub(super) starved: Option<Instant>,
    underruns: u32,
    stamp: Option<Instant>,
    /// The last sound went to a loudspeaker.
    pub(super) is_heard: bool,
}

impl State {
    /// Frames that may wait now. An app that fills its buffer before the start finds the room that it knows of.
    fn reach(&self) -> usize {
        let plays = self.started && self.status == Status::Playing;
        self.limit + if plays { self.spare } else { 0 }
    }

    /// Gives an app more room that comes when most of its sound has played. `silent` is how long nothing has played.
    fn look_whether_late(&mut self, silent: Option<Duration>) {
        let plays = self.started && self.status == Status::Playing && silent.is_none_or(|s| s < GAP);
        if plays && self.is_ahead && 4 * self.source.ready() < self.reach() {
            self.spare = (2 * self.spare).min(self.source.capacity - self.capacity);
            self.is_ahead = false;
        }
    }

    /// Forgets the frames on their way to the mixer.
    fn clear(&mut self) {
        self.resampler.clear();
        if let Some(s) = &mut self.stretch {
            s.clear();
        }
    }
}

type Listener = Box<dyn Fn(Event) + Send + Sync>;

pub struct Track {
    format: Format,
    /// Index of the volume that the user sets for this kind of sound.
    pub(super) group: usize,
    /// Number of the audio session that the sound belongs to.
    session: AtomicI32,
    pub(super) state: Mutex<State>,
    room: Condvar,
    mixer: Weak<Shared>,
    listener: Option<Listener>,
}

/// How a track begins.
pub struct Options {
    pub format: Format,
    /// Frames of the buffer.
    pub frames: usize,
    pub group: usize,
    /// Called when something happens. It must return quickly.
    pub listener: Option<Listener>,
}

/// What happens with the frames of a track.
pub(super) struct Output {
    /// The volume of its group.
    pub level: f32,
    pub heard: bool,
    pub effects: Option<Arc<Effects>>,
}

impl Track {
    pub(super) fn stream(o: Options, mixer: Weak<Shared>) -> Track {
        Track::new(o, Data::Stream(Vec::new()), 0, mixer)
    }

    pub(super) fn clip(o: Options, data: Arc<[u8]>, mixer: Weak<Shared>) -> Track {
        let frames = data.len() / o.format.frame_size();
        Track::new(Options { frames, ..o }, Data::Clip(data), frames, mixer)
    }

    fn new(o: Options, data: Data, written: usize, mixer: Weak<Shared>) -> Track {
        let capacity = o.frames.max(1);
        let spare = |ms| (u64::from(o.format.rate) * u64::from(ms) / 1000) as usize;
        let (first, most) =
            if matches!(data, Data::Clip(_)) { (0, 0) } else { (spare(SPARE.0), spare(SPARE.1)) };
        let source = Source {
            data,
            sample: o.format.sample,
            size: o.format.frame_size(),
            sides: two_channels(o.format.places),
            capacity: capacity + most,
            read: 0,
            written: written as u64,
            turns: (0, 0, 0),
        };
        let state = State {
            status: Status::Stopped,
            source,
            resampler: Resampler::default(),
            stretch: None,
            rate: o.format.rate,
            speed: 1.0,
            pitch: 1.0,
            volume: [1.0; 2],
            chain: None,
            send: None,
            send_level: 0.0,
            shapers: Vec::new(),
            heard: [1.0; 2],
            capacity,
            limit: capacity,
            spare: first,
            is_ahead: false,
            threshold: capacity,
            begins_soon: false,
            waits: None,
            started: false,
            played: 0,
            marker: None,
            period: 0,
            next_period: 0,
            starved: None,
            underruns: 0,
            stamp: None,
            is_heard: false,
        };
        Track {
            format: o.format,
            group: o.group,
            session: AtomicI32::new(0),
            state: Mutex::new(state),
            room: Condvar::new(),
            mixer,
            listener: o.listener,
        }
    }

    pub fn format(&self) -> &Format {
        &self.format
    }

    pub fn session(&self) -> i32 {
        self.session.load(Ordering::Relaxed)
    }

    /// Effects change the sound of a whole session.
    pub fn set_session(&self, session: i32) {
        self.session.store(session, Ordering::Relaxed);
    }

    /// Sends a part of the sound through other effects, and adds what comes back.
    pub fn set_send(&self, to: Option<Arc<Effects>>) {
        self.state.lock().send = to.map(|effects| (effects, Box::default()));
    }

    /// How much of the sound goes there, from 0 to 1.
    pub fn set_send_level(&self, level: f32) {
        self.state.lock().send_level = level.clamp(0.0, 1.0);
    }

    fn note_gap(&self) {
        if let Some(m) = self.mixer.upgrade() {
            m.gaps.app.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn wake_mixer(&self) {
        if let Some(m) = self.mixer.upgrade() {
            m.wake();
        }
    }

    pub fn start(&self) {
        {
            let mut s = self.state.lock();
            if s.status == Status::Playing {
                return;
            }
            if s.status != Status::Paused {
                s.played = 0;
                s.next_period = s.period;
                if matches!(s.source.data, Data::Clip(_)) {
                    s.source.read = 0;
                    s.clear();
                }
                s.started = false;
            }
            // The time of a sound from before a pause says nothing about the sound that comes now.
            (s.stamp, s.starved, s.waits) = (None, None, None);
            // The first sound has its volume at once.
            s.heard = s.volume;
            s.status = Status::Playing;
        }
        self.wake_mixer();
    }

    /// The sound ends here, and goes on here with the next start. A writer that waits returns.
    pub fn pause(&self) {
        let mut s = self.state.lock();
        if matches!(s.status, Status::Playing | Status::Draining) {
            s.status = Status::Paused;
        }
        drop(s);
        self.room.notify_all();
    }

    /// What was written still plays. A clip ends at once.
    pub fn stop(&self) {
        let mut s = self.state.lock();
        s.status = match s.status {
            Status::Playing if !matches!(s.source.data, Data::Clip(_)) => Status::Draining,
            Status::Draining => Status::Draining,
            _ => Status::Stopped,
        };
        if s.status == Status::Stopped && matches!(s.source.data, Data::Clip(_)) {
            s.source.turns.2 = 0;
        }
        drop(s);
        self.room.notify_all();
    }

    /// Forgets what was written and not played. Does nothing while the sound plays.
    pub fn flush(&self) {
        let mut s = self.state.lock();
        if s.status == Status::Playing || matches!(s.source.data, Data::Clip(_)) {
            return;
        }
        s.status = Status::Stopped;
        s.source.read = s.source.written;
        (s.played, s.stamp, s.started) = (0, None, false);
        s.next_period = s.period;
        s.clear();
        drop(s);
        self.room.notify_all();
    }

    pub fn is_playing(&self) -> bool {
        matches!(self.state.lock().status, Status::Playing | Status::Draining)
    }

    /// Writes whole frames and returns the number of bytes that found room. It waits for room as long as the sound plays,
    /// but at most for `wait`.
    pub fn write(&self, bytes: &[u8], wait: Option<Duration>) -> usize {
        let size = self.format.frame_size();
        let end = wait.and_then(|w| Instant::now().checked_add(w));
        let mut done = 0;
        let mut s = self.state.lock();
        if matches!(s.source.data, Data::Clip(_)) {
            return 0;
        }
        loop {
            let room = s.reach().saturating_sub(s.source.ready());
            let count = (room * size).min((bytes.len() - done) / size * size);
            if count > 0 {
                let silent = s.starved.map(|since| since.elapsed());
                s.look_whether_late(silent);
                s.source.put(&bytes[done..done + count]);
                done += count;
                s.is_ahead |= 2 * s.source.ready() >= s.reach();
                if s.starved.take().is_some() && s.status == Status::Playing {
                    if s.started && s.is_heard && silent.is_some_and(|s| s < GAP) {
                        self.note_gap();
                    }
                    drop(s);
                    self.wake_mixer();
                    s = self.state.lock();
                }
            }
            if done + size > bytes.len() || s.status != Status::Playing {
                return done;
            }
            let late = match end {
                Some(end) => self.room.wait_until(&mut s, end).timed_out(),
                None => {
                    self.room.wait(&mut s);
                    false
                }
            };
            if late && s.reach() <= s.source.ready() {
                return done;
            }
        }
    }

    /// Waits until at most `frames` are left to play, or the sound does not play any more. False when the time is over.
    pub fn wait_until_left(&self, frames: usize, wait: Duration) -> bool {
        let end = Instant::now() + wait;
        let mut s = self.state.lock();
        while s.source.ready() > frames && s.status == Status::Playing {
            if self.room.wait_until(&mut s, end).timed_out() {
                return s.source.ready() <= frames;
            }
        }
        true
    }

    /// Changes the bytes of a clip, from its start.
    pub fn set_clip(&self, data: Arc<[u8]>) {
        let mut s = self.state.lock();
        if matches!(s.source.data, Data::Clip(_)) {
            s.source.written = (data.len() / s.source.size) as u64;
            s.source.capacity = (s.source.written as usize).max(1);
            s.capacity = s.source.capacity;
            s.source.read = s.source.read.min(s.source.written);
            s.source.data = Data::Clip(data);
        }
    }

    pub fn set_volume(&self, left: f32, right: f32) {
        let whole = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.state.lock().volume = [whole(left), whole(right)];
    }

    /// Works with the curves for the volume, which have numbers.
    pub fn shapers<R>(&self, f: impl FnOnce(&mut Vec<(i32, Shaper)>) -> R) -> R {
        f(&mut self.state.lock().shapers)
    }

    /// Frames for each second. Another number than that of the format makes the sound higher or lower.
    pub fn set_rate(&self, rate: u32) {
        self.state.lock().rate = rate.max(1);
    }

    pub fn rate(&self) -> u32 {
        self.state.lock().rate
    }

    /// How fast the sound plays, and how high it is, compared with the original.
    pub fn set_speed(&self, speed: f32, pitch: f32) {
        let mut s = self.state.lock();
        (s.speed, s.pitch) = (speed.clamp(0.01, 20.0), pitch.clamp(0.01, 20.0));
        if (s.speed / s.pitch - 1.0).abs() > 1e-3 && s.stretch.is_none() {
            s.stretch = Some(Box::new(Stretch::new(self.format.rate)));
        }
    }

    /// Speed and pitch.
    pub fn speed(&self) -> (f32, f32) {
        let s = self.state.lock();
        (s.speed, s.pitch)
    }

    /// Repeats a part of a clip. -1 repeats without end, 0 goes on to the end.
    pub fn set_loop(&self, start: u64, end: u64, count: i32) {
        let mut s = self.state.lock();
        s.source.turns = (start, end.max(start + 1), count);
        if count != 0 && s.source.read > end {
            s.source.read = start;
        }
    }

    /// Frames that have played since the start. Zero after a stop.
    pub fn position(&self) -> u64 {
        let s = self.state.lock();
        if matches!(s.status, Status::Stopped | Status::Draining) { 0 } else { s.played }
    }

    /// Frames that have played since the last start, also while the rest plays after a stop.
    pub fn played(&self) -> u64 {
        self.state.lock().played
    }

    /// Frames that have left the buffer since the track was made, by the mixer or by a flush.
    pub fn taken(&self) -> u64 {
        self.state.lock().source.read
    }

    /// Moves a clip to another frame.
    pub fn set_position(&self, frame: u64) {
        let mut s = self.state.lock();
        s.source.read = frame.min(s.source.written);
        s.played = frame;
        s.clear();
        if s.status == Status::Over {
            s.status = Status::Paused;
        }
    }

    /// Frames that have played, and when the last of them left the mixer.
    pub fn stamp(&self) -> Option<(u64, Instant)> {
        let s = self.state.lock();
        s.stamp.filter(|_| s.status != Status::Stopped).map(|at| (s.played, at))
    }

    pub fn capacity(&self) -> usize {
        self.state.lock().capacity
    }

    /// How many frames may wait now, so that a writer finds room when fewer are left.
    pub fn reach(&self) -> usize {
        self.state.lock().reach()
    }

    pub fn limit(&self) -> usize {
        self.state.lock().limit
    }

    /// Sets how many frames of the buffer are in use, and returns what it is now.
    pub fn set_limit(&self, frames: usize) -> usize {
        let mut s = self.state.lock();
        s.limit = frames.clamp(1, s.capacity);
        s.threshold = s.threshold.min(s.limit);
        s.limit
    }

    /// For an app that does not fill its buffer first: the sound begins with half of the buffer, or with less after a short time. The
    /// first frames alone would make a gap when the next ones are a little late.
    pub fn begin_soon(&self) {
        let mut s = self.state.lock();
        s.threshold = (s.limit / 2).max(1);
        s.begins_soon = true;
    }

    pub fn threshold(&self) -> usize {
        self.state.lock().threshold
    }

    /// Sets how many frames must be there before the sound begins.
    pub fn set_threshold(&self, frames: usize) -> usize {
        let mut s = self.state.lock();
        s.threshold = frames.clamp(1, s.limit);
        s.threshold
    }

    /// How often there was nothing to play in the middle.
    pub fn underruns(&self) -> u32 {
        self.state.lock().underruns
    }

    pub fn set_marker(&self, frame: Option<u64>) {
        self.state.lock().marker = frame;
    }

    pub fn marker(&self) -> Option<u64> {
        self.state.lock().marker
    }

    /// Frames between two reports. Zero ends them.
    pub fn set_period(&self, frames: u32) {
        let mut s = self.state.lock();
        s.period = frames.into();
        s.next_period = s.played + u64::from(frames);
    }

    pub fn period(&self) -> u32 {
        self.state.lock().period as u32
    }

    /// True when the mixer has something to do for this track.
    pub(super) fn is_active(&self) -> bool {
        let s = self.state.lock();
        matches!(s.status, Status::Playing | Status::Draining)
            && s.starved.is_none_or(|t| t.elapsed() < PATIENCE)
    }

    /// Adds the next frames of the track to `out`, or only lets the time pass when nobody listens.
    pub(super) fn play(&self, out: &mut [Frame], block: &mut [Frame], to: Output, now: Instant) {
        let mut events = [None; 4];
        let mut count = 0;
        let mut tell = |e: Event| {
            if let Some(place) = events.get_mut(count) {
                *place = Some(e);
                count += 1;
            }
        };
        {
            let mut guard = self.state.lock();
            let s = &mut *guard;
            let draining = s.status == Status::Draining;
            if !draining && s.status != Status::Playing {
                return;
            }
            let clip = matches!(s.source.data, Data::Clip(_));
            if !s.started && !draining && !clip && s.source.ready() < s.threshold {
                s.starved.get_or_insert(now);
                let has_waited =
                    s.source.ready() > 0 && now.duration_since(*s.waits.get_or_insert(now)) >= BEGIN;
                if !s.begins_soon || !has_waited {
                    return;
                }
            }
            s.waits = None;
            (s.started, s.is_heard) = (true, to.heard);
            let step = f64::from(s.rate) * f64::from(s.pitch) / f64::from(RATE);
            let change = f64::from(s.speed / s.pitch);
            let before = s.source.read;
            let block = &mut block[..out.len()];
            let (source, stretch) = (&mut s.source, &mut s.stretch);
            let mut taken = 0u64;
            let mut next = || source.next().inspect(|_| taken += 1);
            let made = match stretch {
                Some(stretch) => s.resampler.run(step, block, || stretch.next(change, &mut next)),
                None => s.resampler.run(step, block, next),
            };
            debug_assert!(clip || s.source.read - before == taken);
            let mut level = to.level;
            for (_, shaper) in &mut s.shapers {
                shaper.advance(made as f64 / f64::from(RATE));
                level *= shaper.volume();
            }
            if let Some(effects) = to.effects {
                s.chain.get_or_insert_default().run(&effects, &mut block[..made]);
                if effects.is_watched() {
                    effects.show(&block[..made], s.volume, now);
                }
            }
            if let Some((effects, chain)) = s.send.as_mut().filter(|_| to.heard && s.send_level > 0.0) {
                let mut part = [[0.0; 2]; super::BLOCK];
                let part = &mut part[..made];
                for (to, from) in part.iter_mut().zip(&*block) {
                    *to = from.map(|v| v * s.send_level);
                }
                chain.run(effects, part);
                for (to, from) in block.iter_mut().flatten().zip(part.iter().flatten()) {
                    *to += from;
                }
            }
            if to.heard {
                let want = [s.volume[0] * level, s.volume[1] * level];
                let from = s.heard;
                let part = 1.0 / made.max(1) as f32;
                for (n, (o, f)) in out.iter_mut().zip(&block[..made]).enumerate() {
                    let k = n as f32 * part;
                    o[0] += f[0] * (from[0] + (want[0] - from[0]) * k);
                    o[1] += f[1] * (from[1] + (want[1] - from[1]) * k);
                }
                s.heard = want;
            }
            s.played += taken;
            if taken > 0 {
                (s.stamp, s.starved) = (Some(now), None);
            }
            if s.marker.is_some_and(|m| s.played >= m) {
                s.marker = None;
                tell(Event::Marker);
            }
            if s.period > 0 && s.played >= s.next_period {
                s.next_period += (s.played - s.next_period) / s.period * s.period + s.period;
                tell(Event::Period);
            }
            if made < out.len() {
                if clip || draining {
                    s.status = if clip { Status::Over } else { Status::Stopped };
                    s.clear();
                    s.started = false;
                    tell(Event::End);
                } else if s.starved.is_none() {
                    s.starved = Some(now);
                    s.underruns += 1;
                }
            }
        }
        self.room.notify_all();
        if let Some(listener) = &self.listener {
            events.iter().flatten().for_each(|e| listener(*e));
        }
    }
}
