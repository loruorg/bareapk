//! `libaaudio`: streams of sound that the app fills or reads itself, or from a callback.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bareapk_media::mixer::{Format, Options, Track};
use bareapk_media::pcm::Sample;
use bareapk_native::{Thread, user};
use parking_lot::Mutex;

use super::{Answer, Busy, Function, Guest, Library, long, mixer, places, silence, urgent};
use crate::natives::media::microphone::Microphone;
use crate::natives::media::{new_number, stream_for, system};

const OK: i32 = 0;
const ILLEGAL_ARGUMENT: i32 = -898;
const INTERNAL: i32 = -896;
const INVALID_STATE: i32 = -895;
const INVALID_HANDLE: i32 = -892;
const UNIMPLEMENTED: i32 = -890;
const NULL: i32 = -886;
const TIMEOUT: i32 = -885;
const INVALID_FORMAT: i32 = -883;
const OUT_OF_RANGE: i32 = -882;
const INVALID_RATE: i32 = -880;

/// `AAUDIO_STREAM_STATE_*`.
mod state {
    pub const OPEN: i32 = 2;
    pub const STARTED: i32 = 4;
    pub const PAUSED: i32 = 6;
    pub const FLUSHED: i32 = 8;
    pub const STOPPING: i32 = 9;
    pub const STOPPED: i32 = 10;
    pub const CLOSING: i32 = 11;
}

const RESULTS: [(i32, &str); 18] = [
    (0, "AAUDIO_OK"),
    (-899, "AAUDIO_ERROR_DISCONNECTED"),
    (-898, "AAUDIO_ERROR_ILLEGAL_ARGUMENT"),
    (-896, "AAUDIO_ERROR_INTERNAL"),
    (-895, "AAUDIO_ERROR_INVALID_STATE"),
    (-892, "AAUDIO_ERROR_INVALID_HANDLE"),
    (-890, "AAUDIO_ERROR_UNIMPLEMENTED"),
    (-889, "AAUDIO_ERROR_UNAVAILABLE"),
    (-888, "AAUDIO_ERROR_NO_FREE_HANDLES"),
    (-887, "AAUDIO_ERROR_NO_MEMORY"),
    (-886, "AAUDIO_ERROR_NULL"),
    (-885, "AAUDIO_ERROR_TIMEOUT"),
    (-884, "AAUDIO_ERROR_WOULD_BLOCK"),
    (-883, "AAUDIO_ERROR_INVALID_FORMAT"),
    (-882, "AAUDIO_ERROR_OUT_OF_RANGE"),
    (-881, "AAUDIO_ERROR_NO_SERVICE"),
    (-880, "AAUDIO_ERROR_INVALID_RATE"),
    (i32::MIN, "Unrecognized AAudio error"),
];
const STATES: [&str; 14] = [
    "AAUDIO_STREAM_STATE_UNINITIALIZED",
    "AAUDIO_STREAM_STATE_UNKNOWN",
    "AAUDIO_STREAM_STATE_OPEN",
    "AAUDIO_STREAM_STATE_STARTING",
    "AAUDIO_STREAM_STATE_STARTED",
    "AAUDIO_STREAM_STATE_PAUSING",
    "AAUDIO_STREAM_STATE_PAUSED",
    "AAUDIO_STREAM_STATE_FLUSHING",
    "AAUDIO_STREAM_STATE_FLUSHED",
    "AAUDIO_STREAM_STATE_STOPPING",
    "AAUDIO_STREAM_STATE_STOPPED",
    "AAUDIO_STREAM_STATE_CLOSING",
    "AAUDIO_STREAM_STATE_CLOSED",
    "AAUDIO_STREAM_STATE_DISCONNECTED",
];

/// What an app chooses for a stream, and asks from it later.
#[derive(Clone, Copy)]
#[repr(usize)]
enum Key {
    Device,
    Rate,
    Channels,
    Mask,
    Format,
    Sharing,
    Direction,
    Capacity,
    Performance,
    Usage,
    Content,
    Spatial,
    Spatialized,
    Preset,
    Capture,
    Session,
    Private,
    /// Frames for each call of the app.
    Turn,
    Count,
}

const SETTERS: [(&str, Key); 19] = [
    ("DeviceId", Key::Device),
    ("SampleRate", Key::Rate),
    ("ChannelCount", Key::Channels),
    ("SamplesPerFrame", Key::Channels),
    ("ChannelMask", Key::Mask),
    ("Format", Key::Format),
    ("SharingMode", Key::Sharing),
    ("Direction", Key::Direction),
    ("BufferCapacityInFrames", Key::Capacity),
    ("PerformanceMode", Key::Performance),
    ("Usage", Key::Usage),
    ("ContentType", Key::Content),
    ("SpatializationBehavior", Key::Spatial),
    ("IsContentSpatialized", Key::Spatialized),
    ("InputPreset", Key::Preset),
    ("AllowedCapturePolicy", Key::Capture),
    ("SessionId", Key::Session),
    ("PrivacySensitive", Key::Private),
    ("FramesPerDataCallback", Key::Turn),
];

#[derive(Clone)]
struct Values([i32; Key::Count as usize]);

impl Default for Values {
    fn default() -> Values {
        let mut v = Values([0; Key::Count as usize]);
        // No session, and a stream that shares the loudspeaker without a wish for its speed.
        *v.at(Key::Session) = -1;
        *v.at(Key::Sharing) = 1;
        *v.at(Key::Performance) = 10;
        v
    }
}

impl Values {
    fn at(&mut self, key: Key) -> &mut i32 {
        &mut self.0[key as usize]
    }

    fn get(&self, key: Key) -> i32 {
        self.0[key as usize]
    }

    /// Puts a value where the app has left the choice open.
    fn or(&mut self, key: Key, value: i32) -> i32 {
        let v = self.at(key);
        if *v == 0 {
            *v = value;
        }
        *v
    }
}

/// An `AAudioStreamBuilder`.
#[derive(Clone, Default)]
pub(in crate::guest) struct Builder {
    values: Values,
    /// The function that gives or takes the sound, and a word for it.
    callback: Option<(u64, u64)>,
}

enum End {
    Out(Arc<Track>),
    In(Microphone),
}

struct State {
    now: i32,
    /// Counts the starts. A thread that knows an older number ends.
    run: u64,
    /// Sound that the app has given and that found no room before a pause.
    rest: Vec<u8>,
    /// Frames that had played before the last start.
    base: u64,
}

/// An `AAudioStream`.
pub(in crate::guest) struct Stream {
    values: Values,
    callback: Option<(u64, u64)>,
    sample: Sample,
    /// Bytes of a frame.
    frame: usize,
    burst: usize,
    end: End,
    state: Mutex<State>,
    busy: Busy,
    /// Frames that the app has written or read.
    done: AtomicU64,
}

impl Stream {
    /// The state now. A stop ends by itself when everything has played.
    fn now(&self) -> i32 {
        let mut s = self.state.lock();
        if s.now == state::STOPPING && !matches!(&self.end, End::Out(track) if track.is_playing()) {
            s.now = state::STOPPED;
        }
        s.now
    }

    fn is_running(&self, run: u64) -> bool {
        let s = self.state.lock();
        s.run == run && s.now == state::STARTED
    }

    fn stop(&self) {
        let mut s = self.state.lock();
        s.now = state::STOPPING;
        match &self.end {
            End::Out(track) => track.stop(),
            End::In(microphone) => microphone.stop(),
        }
    }

    /// Ends the sound, and the thread that calls the app.
    pub fn close(&self) {
        self.state.lock().now = state::CLOSING;
        match &self.end {
            End::Out(track) => {
                track.pause();
                track.flush();
            }
            End::In(microphone) => microphone.stop(),
        }
        self.busy.close();
    }

    /// Asks the app for sound, or gives it some, as long as the stream runs.
    fn turn(&self, t: &mut Thread, name: u64, run: u64, (function, word): (u64, u64)) {
        urgent(t);
        let frames = match self.values.get(Key::Turn) {
            0 => self.burst,
            n => n as usize,
        };
        let mut buffer = silence(frames * self.frame, self.sample);
        let Ok(place) = t.lend(buffer.clone()) else { return };
        let mut rest = std::mem::take(&mut self.state.lock().rest);
        while self.is_running(run) {
            match &self.end {
                End::Out(track) if !rest.is_empty() => {
                    let done = track.write(&rest, None);
                    self.done.fetch_add((done / self.frame) as u64, Ordering::Relaxed);
                    rest.drain(..done);
                    continue;
                }
                End::Out(_) => (),
                End::In(microphone) => {
                    buffer = microphone.read(frames, None, |_| ());
                    self.done.fetch_add((buffer.len() / self.frame) as u64, Ordering::Relaxed);
                    if buffer.len() < frames * self.frame {
                        return;
                    }
                }
            }
            // The app writes into this memory, or reads from it.
            if user::write_bytes(place.address(), &buffer).is_err() {
                return;
            }
            match self.busy.call(t, function, &[name, word, place.address(), frames as u64]) {
                None => return,
                Some(answer) if answer as i32 == 0 => (),
                Some(_) => {
                    if self.is_running(run) {
                        self.stop();
                    }
                    return;
                }
            }
            if matches!(self.end, End::Out(_)) {
                let Ok(made) = place.read() else { return };
                rest = made;
            }
        }
        self.state.lock().rest = rest;
    }
}

fn new_builder(g: &Guest, t: &mut Thread) -> Answer {
    let name = g.audio_builders.lend(Arc::default());
    if t.write_address(t.argument(0), name).is_err() {
        g.audio_builders.release(name);
        return Ok(NULL as u64);
    }
    Ok(OK as u64)
}

fn set_callback(g: &Guest, t: &mut Thread) -> Answer {
    if let Some(b) = g.audio_builders.get(t.argument(0)) {
        b.lock().callback = Some((t.argument(1), t.argument(2))).filter(|c| c.0 != 0);
    }
    Ok(0)
}

fn open_stream(g: &Guest, t: &mut Thread) -> Answer {
    let result = match (g.audio_builders.get(t.argument(0)), t.argument(1)) {
        (None, _) | (_, 0) => Err(NULL),
        (Some(b), _) => {
            let builder = b.lock().clone();
            build(g, builder)
        }
    };
    Ok(match result {
        Ok(stream) => {
            let name = g.audio_streams.lend(Arc::new(stream));
            if t.write_address(t.argument(1), name).is_ok() { OK } else { NULL }
        }
        Err(e) => e,
    } as u64)
}

fn build(g: &Guest, Builder { mut values, callback }: Builder) -> Result<Stream, i32> {
    use Key::*;
    let input = match values.get(Direction) {
        0 => false,
        1 => true,
        _ => return Err(ILLEGAL_ARGUMENT),
    };
    let rate = values.or(Rate, 48_000);
    if !(system::LOWEST_RATE..=system::HIGHEST_RATE).contains(&rate) {
        return Err(INVALID_RATE);
    }
    let sample = match values.or(Format, 2) {
        1 => Sample::I16,
        2 => Sample::F32,
        3 => Sample::I24,
        4 => Sample::I32,
        _ => return Err(INVALID_FORMAT),
    };
    let marked = (values.get(Mask) as u32).count_ones() as i32;
    let channels = values.or(Channels, if marked > 0 { marked } else { 2 });
    if !(1..=32).contains(&channels) || values.get(Capacity) < 0 || values.get(Turn) < 0 {
        return Err(OUT_OF_RANGE);
    }
    let places = places(channels as usize, values.get(Mask) as u32);
    values.or(Mask, places as i32);
    let burst = (rate as usize).div_ceil(100);
    let turn = values.get(Turn) as usize;
    let capacity = match values.get(Capacity) as usize {
        0 => 8 * burst,
        n => n,
    };
    // A turn of the app must find room.
    let capacity = capacity.max(2 * burst).max(2 * turn);
    *values.at(Capacity) = capacity as i32;
    values.or(Device, if input { system::MICROPHONE } else { system::SPEAKER });
    let usage = values.or(Usage, 1);
    for (key, value) in [(Content, 2), (Spatial, 1), (Capture, 1), (Preset, 6)] {
        values.or(key, value);
    }
    // Nobody has the loudspeaker alone.
    *values.at(Sharing) = 1;
    let vm = g.vm().ok_or(INTERNAL)?;
    if values.get(Session) == 0 {
        *values.at(Session) = new_number(&vm);
    }
    let format = self::Format { rate: rate as u32, places, sample };
    let end = if input {
        End::In(Microphone::new(&vm, format, capacity).ok_or(INTERNAL)?)
    } else {
        let group = stream_for(usage) as usize;
        let track =
            mixer(g).ok_or(INTERNAL)?.stream(Options { format, frames: capacity, group, listener: None });
        if values.get(Performance) == 12 {
            track.set_limit((2 * burst).max(turn));
        }
        track.set_threshold(1);
        End::Out(track)
    };
    Ok(Stream {
        callback,
        sample,
        frame: channels as usize * sample.size(),
        burst,
        end,
        state: Mutex::new(State { now: state::OPEN, run: 0, rest: vec![], base: 0 }),
        busy: Busy::default(),
        done: AtomicU64::new(0),
        values,
    })
}

type Action = fn(&Guest, &Arc<Stream>, &mut Thread) -> i64;

/// Does something with the stream of the first argument.
fn with(g: &Guest, t: &mut Thread, f: Action) -> Answer {
    let result = match (g.audio_streams.get(t.argument(0)), t.argument(0)) {
        (Some(s), _) => f(g, &s, t),
        (None, 0) => NULL.into(),
        (None, _) => INVALID_HANDLE.into(),
    };
    Ok(result as u64)
}

fn start(g: &Guest, stream: &Arc<Stream>, t: &mut Thread) -> i64 {
    // A stop may have ended since somebody looked last.
    let before = stream.now();
    let mut s = stream.state.lock();
    if s.now != before || matches!(before, state::STARTED | state::STOPPING | state::CLOSING) {
        return INVALID_STATE.into();
    }
    s.now = state::STARTED;
    s.run += 1;
    let run = s.run;
    match &stream.end {
        End::Out(track) => {
            if before != state::PAUSED {
                s.base = track.taken();
            }
            track.start();
        }
        End::In(microphone) => microphone.start(),
    }
    drop(s);
    if let Some(callback) = stream.callback {
        let (stream, name) = (stream.clone(), t.argument(0));
        if !g.worker(t, "AAudio", move |t| stream.turn(t, name, run, callback)) {
            return INTERNAL.into();
        }
    }
    OK.into()
}

fn pause(_: &Guest, stream: &Arc<Stream>, _: &mut Thread) -> i64 {
    let End::Out(track) = &stream.end else { return UNIMPLEMENTED.into() };
    let now = stream.now();
    if matches!(now, state::STOPPING | state::CLOSING) {
        return INVALID_STATE.into();
    }
    if now != state::PAUSED {
        stream.state.lock().now = state::PAUSED;
        track.pause();
    }
    OK.into()
}

fn stop(_: &Guest, stream: &Arc<Stream>, _: &mut Thread) -> i64 {
    match stream.now() {
        state::CLOSING => return INVALID_STATE.into(),
        state::STARTED => stream.stop(),
        state::STOPPING | state::STOPPED => (),
        _ => stream.state.lock().now = state::STOPPED,
    }
    OK.into()
}

fn flush(_: &Guest, stream: &Arc<Stream>, _: &mut Thread) -> i64 {
    let End::Out(track) = &stream.end else { return UNIMPLEMENTED.into() };
    if matches!(stream.now(), state::STARTED | state::STOPPING | state::CLOSING) {
        return INVALID_STATE.into();
    }
    track.flush();
    let mut s = stream.state.lock();
    s.now = state::FLUSHED;
    s.rest.clear();
    OK.into()
}

/// Ends the sound. The rest of the functions still know the stream until it is closed.
fn release(_: &Guest, stream: &Arc<Stream>, _: &mut Thread) -> i64 {
    stream.close();
    stream.busy.end();
    OK.into()
}

fn close(g: &Guest, stream: &Arc<Stream>, t: &mut Thread) -> i64 {
    release(g, stream, t);
    g.audio_streams.remove(t.argument(0));
    OK.into()
}

fn wait_for_change(_: &Guest, stream: &Arc<Stream>, t: &mut Thread) -> i64 {
    let (old, out, wait) = (t.argument(1) as i32, t.argument(2), long(t, 3) as i64);
    let end = Instant::now().checked_add(Duration::from_nanos(wait.max(0) as u64));
    loop {
        let now = stream.now();
        let late = end.is_some_and(|end| Instant::now() >= end);
        if now != old || late {
            if out != 0 {
                let _ = user::write(out, now);
            }
            return if now != old { OK } else { TIMEOUT }.into();
        }
        std::thread::sleep(Duration::from_millis(2).min(Duration::from_nanos(wait.max(0) as u64)));
    }
}

/// Reads or writes frames, and returns their number.
fn transfer(stream: &Stream, t: &Thread, input: bool) -> i64 {
    let (at, frames, wait) = (t.argument(1), t.argument(2) as i32, long(t, 3) as i64);
    if at == 0 {
        return NULL.into();
    }
    if frames < 0 {
        return ILLEGAL_ARGUMENT.into();
    }
    if stream.callback.is_some() && stream.now() == state::STARTED {
        return INVALID_STATE.into();
    }
    let time = Some(Duration::from_nanos(wait.max(0) as u64));
    let bytes = frames as u64 * stream.frame as u64;
    let done = match &stream.end {
        // The bytes come from the app before the track is locked. Its memory may be packed, and the loudspeaker does not wait.
        End::Out(track) if !input => match user::read_bytes(at, bytes as usize) {
            // A stream that goes through the mixer of a phone waits until all frames have room, however short the time is. Game
            // libraries give 1 ms, and throw away what did not find room.
            Ok(b) => track.write(&b, (wait <= 0).then_some(Duration::ZERO)) / stream.frame,
            Err(_) => return ILLEGAL_ARGUMENT.into(),
        },
        End::In(microphone) if input => {
            let bytes = microphone.read(frames as usize, time, |_| ());
            if user::write_bytes(at, &bytes).is_err() {
                return ILLEGAL_ARGUMENT.into();
            }
            bytes.len() / stream.frame
        }
        _ => return INVALID_STATE.into(),
    };
    stream.done.fetch_add(done as u64, Ordering::Relaxed);
    done as i64
}

/// Frames that went in and out.
fn frames(stream: &Stream) -> (u64, u64) {
    let own = stream.done.load(Ordering::Relaxed);
    match &stream.end {
        End::Out(track) => (own, track.taken()),
        End::In(microphone) => (microphone.made().unwrap_or(own).max(own), own),
    }
}

fn stamp(_: &Guest, stream: &Arc<Stream>, t: &mut Thread) -> i64 {
    if stream.now() != state::STARTED {
        return INVALID_STATE.into();
    }
    let Ok(now) = t.os().clock_gettime(t.argument(1) as i32) else { return ILLEGAL_ARGUMENT.into() };
    let (position, age) = match &stream.end {
        End::Out(track) => match track.stamp() {
            Some((played, at)) => (stream.state.lock().base + played, at.elapsed()),
            // Nothing has played yet.
            None => return INVALID_STATE.into(),
        },
        End::In(microphone) => (microphone.made().unwrap_or(0), Duration::ZERO),
    };
    let time = now - age.as_nanos() as i64;
    if user::write(t.argument(2), position).is_err() || user::write(t.argument(3), time).is_err() {
        return NULL.into();
    }
    OK.into()
}

fn set_size(_: &Guest, stream: &Arc<Stream>, t: &mut Thread) -> i64 {
    match &stream.end {
        End::Out(track) => track.set_limit((t.argument(1) as i32).max(1) as usize) as i64,
        End::In(_) => UNIMPLEMENTED.into(),
    }
}

const ACTIONS: [(&str, Action); 21] = [
    ("requestStart", start),
    ("requestPause", pause),
    ("requestStop", stop),
    ("requestFlush", flush),
    ("release", release),
    ("close", close),
    ("waitForStateChange", wait_for_change),
    ("getState", |_, s, _| s.now().into()),
    ("read", |_, s, t| transfer(s, t, true)),
    ("write", |_, s, t| transfer(s, t, false)),
    ("getFramesWritten", |_, s, _| frames(s).0 as i64),
    ("getFramesRead", |_, s, _| frames(s).1 as i64),
    ("getTimestamp", stamp),
    ("setBufferSizeInFrames", set_size),
    ("getBufferSizeInFrames", |_, s, _| match &s.end {
        End::Out(track) => track.limit() as i64,
        End::In(microphone) => microphone.frames as i64,
    }),
    ("getFramesPerBurst", |_, s, _| s.burst as i64),
    ("getXRunCount", |_, s, _| match &s.end {
        End::Out(track) => track.underruns().into(),
        End::In(_) => 0,
    }),
    ("getHardwareSampleRate", |_, _, _| 48_000),
    ("getHardwareChannelCount", |_, _, _| 2),
    ("getHardwareFormat", |_, _, _| 2),
    ("isMMapUsed", |_, _, _| 0),
];

const FUNCTIONS: [(&str, Function); 10] = [
    ("AAudio_createStreamBuilder", new_builder),
    ("AAudio_convertResultToText", |g, t| {
        let code = t.argument(0) as i32;
        let found = RESULTS.iter().find(|r| r.0 == code).unwrap_or(&RESULTS[RESULTS.len() - 1]);
        Ok(g.constant(t, found.1))
    }),
    ("AAudio_convertStreamStateToText", |g, t| {
        Ok(g.constant(t, STATES.get(t.argument(0) as usize).unwrap_or(&STATES[1])))
    }),
    // Sound goes through the mixer, never through memory that the app shares with the loudspeaker.
    ("AAudio_getMMapPolicy", |_, _| Ok(1)),
    ("AAudio_setMMapPolicy", |_, _| Ok(0)),
    ("AAudioStreamBuilder_setDataCallback", set_callback),
    // The loudspeaker never goes away, so no stream gets an error.
    ("AAudioStreamBuilder_setErrorCallback", |_, _| Ok(0)),
    ("AAudioStreamBuilder_openStream", open_stream),
    ("AAudioStreamBuilder_delete", |g, t| {
        Ok(if g.audio_builders.release(t.argument(0)) { OK } else { NULL } as u64)
    }),
    // The app is always the one of the session.
    ("AAudioStreamBuilder_setPackageName", |_, _| Ok(0)),
];

pub(in crate::guest) fn register(library: Library) -> Library {
    let mut library =
        library.functions(&FUNCTIONS).functions(&[("AAudioStreamBuilder_setAttributionTag", |_, _| Ok(0))]);
    for (name, key) in SETTERS {
        library = library.function(&format!("AAudioStreamBuilder_set{name}"), move |g, t| {
            if let Some(b) = g.audio_builders.get(t.argument(0)) {
                *b.lock().values.at(key) = t.argument(1) as i32;
            }
            Ok(0)
        });
        // The questions about yes or no have other names.
        let name = match name {
            "IsContentSpatialized" => "isContentSpatialized".to_owned(),
            "PrivacySensitive" => "isPrivacySensitive".to_owned(),
            _ => format!("get{name}"),
        };
        library = library.function(&format!("AAudioStream_{name}"), move |g, t| {
            let stream = g.audio_streams.get(t.argument(0));
            Ok(stream.map_or(NULL, |s| s.values.get(key)) as u64)
        });
    }
    for (name, action) in ACTIONS {
        library = library.function(&format!("AAudioStream_{name}"), move |g, t| with(g, t, action));
    }
    library
}
