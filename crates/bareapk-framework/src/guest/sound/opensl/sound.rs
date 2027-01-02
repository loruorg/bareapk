//! The sound behind players and recorders.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_media::container::{Seek, Source};
use bareapk_media::mixer::{Format, Options, Track};
use bareapk_media::pcm::Sample;
use bareapk_media::player::{self, Player};
use bareapk_native::{Thread, user};
use parking_lot::Mutex;

use super::super::{mixer, places, urgent};
use super::player::is_prepared;
use super::transport::{AT_END, PAUSED, RUNNING, STOPPED, Transport};
use super::{Call, Object, What, addresses, result};
use crate::guest::text;
use crate::natives::media::microphone::Microphone;
use crate::natives::media::source::File;
use crate::natives::media::system;

/// `SL_DATALOCATOR_*`.
mod locator {
    pub const URI: u32 = 1;
    pub const DEVICE: u32 = 3;
    pub const MIX: u32 = 4;
    pub const QUEUE: u32 = 6;
    pub const DESCRIPTOR: u32 = 0x8000_07bc;
    pub const SIMPLE_QUEUE: u32 = 0x8000_07bd;
}
/// `SL_DATAFORMAT_PCM`, and the one that also tells the kind of the numbers.
const PCM: u32 = 2;
const PCM_WITH_KIND: u32 = 4;
const FLOAT: u32 = 3;

/// Sound of a player that is on its way to the loudspeaker, in milliseconds.
const AHEAD: u32 = 40;
/// A buffer is done after this time at the earliest, or after half of its own sound. A phone plays a part of it first, so some
/// apps count a buffer only behind the call that gives it, and never give another one when they hear of its end before.
const SOONEST: Duration = Duration::from_millis(30);
/// Most bytes that go to the mixer or come from the microphone at once.
const PART: usize = 16 << 10;

const STREAM: &str = "androidPlaybackStreamType";
const SETTINGS: [&str; 3] = [STREAM, "androidPerformanceMode", "androidRecordingPreset"];

/// Where the sound comes from.
enum Kind {
    Queue(Format),
    File(Result<Arc<dyn Source>, u32>),
    Microphone(Format),
}

/// What a realized object works with.
enum Made {
    Track(Arc<Track>),
    File(Box<Player>),
    Microphone(Microphone),
}

/// Volumes are hundredths of a decibel. The place goes from -1000 on the left to 1000 on the right.
#[derive(Default)]
pub(super) struct Volume {
    pub level: i16,
    pub direct: i16,
    pub mute: bool,
    pub is_placed: bool,
    pub place: i16,
}

impl Volume {
    /// How loud both sides are.
    fn sides(&self) -> (f32, f32) {
        if self.mute {
            return (0.0, 0.0);
        }
        let all = 10f32.powf((f32::from(self.level) + f32::from(self.direct)) / 2000.0);
        let place = if self.is_placed { f32::from(self.place) / 1000.0 } else { 0.0 };
        (all * (1.0 - place).min(1.0), all * (1.0 + place).min(1.0))
    }
}

/// What the app wants to know about the loading of a file.
#[derive(Default)]
pub(super) struct Prefetch {
    pub callback: Option<(u64, u64, u64)>,
    pub mask: u32,
    told: bool,
}

pub(super) struct Sound {
    pub transport: Transport,
    kind: Kind,
    made: OnceLock<Made>,
    pub volume: Mutex<Volume>,
    /// In thousandths.
    rate: AtomicU16,
    settings: Mutex<HashMap<&'static str, u32>>,
    pub prefetch: Mutex<Prefetch>,
    /// Frames that were recorded since the start, and milliseconds after which the recording stops.
    recorded: AtomicU64,
    limit: AtomicU32,
}

/// The two addresses in an `SLDataSource` or an `SLDataSink`, with the kind of place that the first one describes.
fn parts(t: &Thread, at: u64) -> Result<(u64, u64, u32), u32> {
    let [place, format] = addresses(t, at).map_err(|_| result::PARAMETER_INVALID)?;
    let kind = user::read::<u32>(place).map_err(|_| result::PARAMETER_INVALID)?;
    Ok((place, format, kind))
}

/// Reads an `SLDataFormat_PCM`.
fn format(at: u64) -> Result<Format, u32> {
    let bad = |_| result::PARAMETER_INVALID;
    let [kind, channels, rate, bits, container, mask, _order] = user::read::<[u32; 7]>(at).map_err(bad)?;
    let float = match kind {
        PCM => false,
        PCM_WITH_KIND => user::read::<u32>(at + 28).map_err(bad)? == FLOAT,
        _ => return Err(result::CONTENT_UNSUPPORTED),
    };
    let sample = match (float, bits, container) {
        (false, 8, 8) => Sample::U8,
        (false, 16, 16) => Sample::I16,
        (false, 24, 24) => Sample::I24,
        (false, 32, 32) => Sample::I32,
        (true, 32, 32) => Sample::F32,
        _ => return Err(result::CONTENT_UNSUPPORTED),
    };
    // The rate is in thousandths.
    let rate = rate / 1000;
    if !(1..=32).contains(&channels) || !(system::LOWEST_RATE..=system::HIGHEST_RATE).contains(&(rate as i32))
    {
        return Err(result::CONTENT_UNSUPPORTED);
    }
    Ok(Format { rate, places: places(channels as usize, mask), sample })
}

/// The number of buffers in the description of a queue.
fn capacity(at: u64) -> Result<usize, u32> {
    match user::read::<u32>(at + 4) {
        Ok(n @ 1..=255) => Ok(n as usize),
        _ => Err(result::PARAMETER_INVALID),
    }
}

/// Opens a file that the app names by its path.
fn open(c: &Call, at: u64) -> Result<Arc<dyn Source>, u32> {
    // The address has its natural place behind the kind.
    let name = c.t.read_address(at + c.t.abi().word()).ok();
    let name = name.and_then(text).ok_or(result::PARAMETER_INVALID)?;
    if let Some((kind, _)) = name.split_once("://").filter(|(kind, _)| *kind != "file") {
        c.missing(&format!("a player for {kind}"));
        return Err(result::CONTENT_UNSUPPORTED);
    }
    let file = File::open(c.t.os(), &name).map_err(|_| result::CONTENT_NOT_FOUND)?;
    Ok(Arc::new(file))
}

impl Sound {
    fn new(kind: Kind, buffers: usize) -> Sound {
        Sound {
            transport: Transport::new(buffers),
            kind,
            made: OnceLock::new(),
            volume: Mutex::default(),
            rate: AtomicU16::new(1000),
            settings: Mutex::default(),
            prefetch: Mutex::default(),
            recorded: AtomicU64::new(0),
            limit: AtomicU32::new(0),
        }
    }

    pub fn player(c: &Call, from: u64, to: u64) -> Result<Sound, u32> {
        if parts(c.t, to)?.2 != locator::MIX {
            c.missing("a player that writes into buffers");
            return Err(result::CONTENT_UNSUPPORTED);
        }
        let (at, described, kind) = parts(c.t, from)?;
        Ok(match kind {
            locator::QUEUE | locator::SIMPLE_QUEUE => {
                Sound::new(Kind::Queue(format(described)?), capacity(at)?)
            }
            locator::URI => Sound::new(Kind::File(open(c, at)), 0),
            locator::DESCRIPTOR => {
                let bad = |_| result::PARAMETER_INVALID;
                let fd = user::read::<i32>(at + 4).map_err(bad)?;
                let [start, size] = user::read::<[i64; 2]>(at + 8).map_err(bad)?;
                // -1 means the rest of the file.
                let size = if size < 0 { i64::MAX } else { size };
                let file = File::new(c.t.os(), fd, start, size).map_err(|_| result::PARAMETER_INVALID)?;
                Sound::new(Kind::File(Ok(Arc::new(file))), 0)
            }
            _ => {
                c.missing(&format!("a player of source {kind:x}"));
                return Err(result::CONTENT_UNSUPPORTED);
            }
        })
    }

    pub fn recorder(c: &Call, from: u64, to: u64) -> Result<Sound, u32> {
        let (at, described, kind) = parts(c.t, to)?;
        if parts(c.t, from)?.2 != locator::DEVICE || !matches!(kind, locator::QUEUE | locator::SIMPLE_QUEUE) {
            c.missing(&format!("a recorder into {kind:x}"));
            return Err(result::CONTENT_UNSUPPORTED);
        }
        Ok(Sound::new(Kind::Microphone(format(described)?), capacity(at)?))
    }

    pub fn is_file(&self) -> bool {
        matches!(self.kind, Kind::File(_))
    }

    /// Gets what the object needs to work.
    pub fn realize(&self, c: &Call) -> u32 {
        let Some(mixer) = mixer(c.guest) else { return result::INTERNAL_ERROR };
        let group = self.settings.lock().get(STREAM).map_or(3, |s| *s as usize);
        let made = match &self.kind {
            Kind::Queue(format) => {
                let frames = (format.rate * AHEAD / 1000) as usize;
                let track = mixer.stream(Options { format: format.clone(), frames, group, listener: None });
                track.begin_soon();
                Made::Track(track)
            }
            Kind::File(Err(e)) => return *e,
            Kind::File(Ok(source)) => {
                let object = Arc::downgrade(&c.object);
                let tell = Box::new(move |event| hear(&object, event));
                match Player::open(source.clone(), mixer, player::Options { group, tell }) {
                    Ok(p) => Made::File(Box::new(p)),
                    Err(e) => {
                        c.missing(&format!("a player for a file: {e}"));
                        return result::CONTENT_CORRUPTED;
                    }
                }
            }
            Kind::Microphone(format) => {
                // The buffers of the app come on top of this one.
                let frames = format.rate as usize / 5;
                let microphone = c.guest.vm().and_then(|vm| Microphone::new(&vm, format.clone(), frames));
                let Some(microphone) = microphone else { return result::CONTENT_UNSUPPORTED };
                Made::Microphone(microphone)
            }
        };
        // An object is realized one time only.
        let _ = self.made.set(made);
        self.change_volume(|_| ());
        self.set_rate(self.rate());
        result::SUCCESS
    }

    pub fn configure(&self, key: &str, value: u32, realized: bool) -> u32 {
        match SETTINGS.iter().find(|s| **s == key) {
            None => result::PARAMETER_INVALID,
            Some(&STREAM) if realized => result::PRECONDITIONS_VIOLATED,
            Some(s) => {
                self.settings.lock().insert(s, value);
                result::SUCCESS
            }
        }
    }

    pub fn configuration(&self, key: &str) -> Option<u32> {
        let known = SETTINGS.contains(&key);
        known.then(|| self.settings.lock().get(key).copied().unwrap_or(if key == STREAM { 3 } else { 0 }))
    }

    pub fn change_volume(&self, f: impl FnOnce(&mut Volume)) {
        let mut v = self.volume.lock();
        f(&mut v);
        let (left, right) = v.sides();
        match self.made.get() {
            Some(Made::Track(track)) => track.set_volume(left, right),
            Some(Made::File(player)) => player.set_volume(left, right),
            Some(Made::Microphone(_)) | None => (),
        }
    }

    pub fn rate(&self) -> u16 {
        self.rate.load(Ordering::Relaxed)
    }

    pub fn set_rate(&self, rate: u16) {
        self.rate.store(rate, Ordering::Relaxed);
        let speed = f32::from(rate) / 1000.0;
        match self.made.get() {
            Some(Made::Track(track)) => track.set_rate((track.format().rate as f32 * speed) as u32),
            Some(Made::File(player)) => player.set_speed(speed, speed),
            Some(Made::Microphone(_)) | None => (),
        }
    }

    pub fn channels(&self) -> usize {
        match (&self.kind, self.made.get()) {
            (Kind::Queue(format) | Kind::Microphone(format), _) => format.channels(),
            (_, Some(Made::File(p))) => {
                p.streams().iter().find_map(|s| Some(s.sound.as_ref()?.channels)).unwrap_or(0)
            }
            _ => 0,
        }
    }

    pub fn duration(&self) -> Option<u32> {
        match self.made.get()? {
            Made::File(player) => Some((player.duration()? / 1000) as u32),
            Made::Track(_) | Made::Microphone(_) => None,
        }
    }

    /// Milliseconds that have played or were recorded, for an object that does not stand still at its start.
    fn passed(&self) -> u32 {
        match (self.made.get(), &self.kind) {
            (Some(Made::Track(track)), _) => (track.played() * 1000 / u64::from(track.format().rate)) as u32,
            (Some(Made::File(player)), _) => (player.position() / 1000) as u32,
            (Some(Made::Microphone(_)), Kind::Microphone(format)) => {
                (self.recorded.load(Ordering::Relaxed) * 1000 / u64::from(format.rate)) as u32
            }
            _ => 0,
        }
    }

    pub fn position(&self) -> u32 {
        if self.transport.state().mode == STOPPED { 0 } else { self.passed() }
    }

    pub fn seek(&self, to: u32, exactly: bool) -> u32 {
        match self.made.get() {
            Some(Made::File(player)) => {
                player.seek(i64::from(to) * 1000, if exactly { Seek::Closest } else { Seek::Before });
                self.transport.state().count_from(to);
                result::SUCCESS
            }
            _ => result::PRECONDITIONS_VIOLATED,
        }
    }

    pub fn set_looping(&self, on: bool) -> u32 {
        match self.made.get() {
            Some(Made::File(player)) => {
                player.set_looping(on);
                result::SUCCESS
            }
            _ => result::PRECONDITIONS_VIOLATED,
        }
    }

    pub fn is_looping(&self) -> bool {
        matches!(self.made.get(), Some(Made::File(player)) if player.is_looping())
    }

    /// Sets after how many milliseconds a recording stops. Zero is never.
    pub fn set_limit(&self, limit: u32) {
        self.limit.store(limit, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        self.transport.clear();
        if let Some(Made::Track(track)) = self.made.get() {
            track.flush();
        }
    }

    pub fn set_mode(&self, c: &Call, mode: u32) -> u32 {
        let Some(made) = self.made.get() else { return result::PRECONDITIONS_VIOLATED };
        let mut s = self.transport.state();
        let before = std::mem::replace(&mut s.mode, mode);
        if before == mode {
            return result::SUCCESS;
        }
        if mode == RUNNING {
            s.start();
            s.count_from(if before == STOPPED { 0 } else { self.passed() });
        }
        match (made, mode) {
            (Made::Track(track), RUNNING) => track.start(),
            (Made::Track(track), PAUSED) => track.pause(),
            (Made::Track(track), _) => track.stop(),
            (Made::File(player), RUNNING) => player.start(),
            (Made::File(player), PAUSED) => player.pause(),
            (Made::File(player), _) => {
                player.pause();
                player.seek(0, Seek::Before);
            }
            (Made::Microphone(microphone), RUNNING) => {
                if before == STOPPED {
                    self.recorded.store(0, Ordering::Relaxed);
                }
                microphone.start();
            }
            (Made::Microphone(microphone), _) => microphone.stop(),
        }
        drop(s);
        self.transport.changed.notify_all();
        self.work(c)
    }

    /// Starts the thread of the object when there is something to do or to tell.
    pub fn work(&self, c: &Call) -> u32 {
        let mut s = self.transport.state();
        let needed = match self.made.get() {
            None => false,
            Some(Made::File(_)) => s.has_listener() || self.prefetch.lock().callback.is_some(),
            Some(Made::Track(_) | Made::Microphone(_)) => s.mode == RUNNING,
        };
        if !needed || s.worker || s.ended {
            return result::SUCCESS;
        }
        s.worker = true;
        drop(s);
        let object = c.object.clone();
        let run = move |t: &mut Thread| {
            urgent(t);
            if let What::Sound(sound) = &object.what {
                sound.run(t);
            }
        };
        if c.guest.worker(c.t, "AudioTrack", run) {
            return result::SUCCESS;
        }
        self.transport.state().worker = false;
        result::INTERNAL_ERROR
    }

    /// Ends the sound and the thread, when the callback that may run now is over.
    pub fn end(&self) {
        self.close();
        self.transport.busy.end();
    }

    /// The same without waiting for the callback.
    pub fn close(&self) {
        let mut s = self.transport.state();
        (s.ended, s.mode) = (true, STOPPED);
        s.buffers.clear();
        drop(s);
        match self.made.get() {
            Some(Made::Track(track)) => track.pause(),
            Some(Made::File(player)) => player.pause(),
            Some(Made::Microphone(microphone)) => microphone.stop(),
            None => (),
        }
        self.transport.busy.close();
        self.transport.changed.notify_all();
    }

    /// The work of the thread. `None` when it must end.
    fn run(&self, t: &mut Thread) -> Option<()> {
        match (self.made.get()?, &self.kind) {
            (Made::Track(track), _) => self.play(t, track),
            (Made::Microphone(microphone), _) => self.record(t, microphone),
            _ => self.listen(t),
        }
    }

    /// Brings the buffers of the app to the mixer.
    fn play(&self, t: &mut Thread, track: &Track) -> Option<()> {
        let frame = track.format().frame_size();
        let mut s = self.transport.state();
        loop {
            if s.mode == RUNNING {
                s.look(self.passed());
            }
            s = self.transport.tell_all(s, t).filter(|s| !s.ended)?;
            let first = s.buffers.front().map(|b| (b.at, b.size, b.since));
            let Some((at, size, since)) = first.filter(|_| s.mode == RUNNING) else {
                if s.mode == RUNNING && s.buffers.is_empty() && s.run_dry() {
                    continue;
                }
                let patience = s.patience();
                self.transport.changed.wait_for(&mut s, patience);
                continue;
            };
            if s.done + frame > size {
                // The part that is left is longer than this, so the next buffer still comes in time.
                let half = (size / frame) as u64 * 500_000 / u64::from(track.rate());
                let rest = Duration::from_micros(half).min(SOONEST).saturating_sub(since.elapsed());
                if rest.is_zero() {
                    s = self.transport.finish(s, t)?;
                } else {
                    let patience = s.patience();
                    self.transport.changed.wait_for(&mut s, rest.min(patience));
                }
                continue;
            }
            let part = (size - s.done).min(PART);
            // A buffer that is not there any more plays as nothing. The lock stays, so that no old sound comes after `Clear`. The
            // bytes come from the app before the track is locked, because its memory may be packed, and the loudspeaker does not wait.
            let written = match user::read_bytes(at + s.done as u64, part) {
                Ok(bytes) => track.write(&bytes, Some(Duration::ZERO)),
                Err(_) => part,
            };
            s.done += written;
            if written == 0 {
                drop(s);
                track.wait_until_left(track.reach().saturating_sub(1), Duration::from_millis(10));
                s = self.transport.state();
            }
        }
    }

    /// Fills the buffers of the app.
    fn record(&self, t: &mut Thread, microphone: &Microphone) -> Option<()> {
        let frame = microphone.format.frame_size();
        let mut s = self.transport.state();
        loop {
            s = self.transport.tell_all(s, t).filter(|s| !s.ended)?;
            let first = s.buffers.front().map(|b| (b.at, b.size));
            let Some((at, size)) = first.filter(|_| s.mode == RUNNING) else {
                let patience = s.patience();
                self.transport.changed.wait_for(&mut s, patience);
                continue;
            };
            let part = (size - s.done).min(PART) / frame;
            drop(s);
            let heard = microphone.read(part, Some(Duration::from_millis(20)), |_| ());
            s = self.transport.state();
            // The app may have taken the buffer back in the meantime.
            if s.buffers.front().is_none_or(|b| b.at != at) {
                continue;
            }
            // A buffer that is not there any more gets nothing.
            let _ = user::write_bytes(at + s.done as u64, &heard);
            s.done += heard.len();
            self.recorded.fetch_add((heard.len() / frame) as u64, Ordering::Relaxed);
            let (now, limit) = (self.passed(), self.limit.load(Ordering::Relaxed));
            s.look(now);
            if limit > 0 && now >= limit {
                s.mode = STOPPED;
                microphone.stop();
                s.tell(AT_END);
            }
            if s.done + frame > size {
                s = self.transport.finish(s, t)?;
            }
        }
    }

    /// Tells the app about a file.
    fn listen(&self, t: &mut Thread) -> Option<()> {
        let mut s = self.transport.state();
        loop {
            if s.mode == RUNNING {
                s.look(self.passed());
            }
            s = self.transport.tell_all(s, t).filter(|s| !s.ended)?;
            let mut prefetch = self.prefetch.lock();
            // The file is there from the start.
            let news =
                prefetch.callback.filter(|_| !prefetch.told && prefetch.mask != 0 && is_prepared(s.mode));
            prefetch.told |= news.is_some();
            let mask = prefetch.mask & 3;
            drop(prefetch);
            if let Some(f) = news {
                s = self.transport.call(s, t, f, &[mask.into()])?;
                continue;
            }
            let patience = s.patience();
            self.transport.changed.wait_for(&mut s, patience);
        }
    }
}

/// What the player of a file tells, from one of its threads.
fn hear(object: &Weak<Object>, event: player::Event) {
    let Some(object) = object.upgrade() else { return };
    let What::Sound(sound) = &object.what else { return };
    if matches!(event, player::Event::Completed | player::Event::Failed(_)) {
        let mut s = sound.transport.state();
        // The app may have started it again already.
        let plays = matches!(sound.made.get(), Some(Made::File(player)) if player.is_playing());
        if s.mode == RUNNING && !plays {
            s.mode = PAUSED;
            s.tell(AT_END);
        }
        drop(s);
        sound.transport.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumes_are_in_decibels() {
        let near = |a: (f32, f32), b: (f32, f32)| {
            assert!((a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3, "{a:?}")
        };
        let mut v = Volume::default();
        near(v.sides(), (1.0, 1.0));
        v.level = -2000;
        near(v.sides(), (0.1, 0.1));
        (v.is_placed, v.place) = (true, 500);
        near(v.sides(), (0.05, 0.1));
        v.place = -1000;
        near(v.sides(), (0.1, 0.0));
        v.mute = true;
        near(v.sides(), (0.0, 0.0));
    }
}
