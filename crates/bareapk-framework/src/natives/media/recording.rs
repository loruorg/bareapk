//! What a `MediaRecorder` does while it records: sound and pictures go through their encoders into one file.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use bareapk_media::codec::BadMedia;
use bareapk_media::codec::encode::{Coded, SoundEncoder};
use bareapk_media::codec::film::PictureEncoder;
use bareapk_media::container::write::{Output, Sink};
use bareapk_vm::Vm;
use parking_lot::{Condvar, Mutex};

use super::events::Listener;
use super::images::{PRIVATE, to_planar};
use super::microphone::Microphone;
use super::muxer::File;
use crate::natives::view::surface::{Frame, Layer, Target};

/// Events: news about the recording, with the reason why it has ended.
const INFO: i32 = 2;
const TOO_LONG: i32 = 800;
const TOO_LARGE: i32 = 801;

/// How long the thread waits for something new.
const BREATH: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Running,
    Paused,
    /// The recording has ended by itself, or because of the app.
    Over,
}

/// What the thread shares with the app.
pub(super) struct Shared {
    phase: Mutex<Phase>,
    changed: Condvar,
    microphone: Option<Microphone>,
    door: Option<Arc<Door>>,
    /// The loudest sample since the app asked for it, from 0 to 32767.
    pub loudest: AtomicI32,
    listener: Listener,
}

impl Shared {
    /// Starts to listen and to look.
    pub fn new(
        microphone: Option<Microphone>,
        door: Option<Arc<Door>>,
        listener: Listener,
        now: i64,
    ) -> Shared {
        if let Some(m) = &microphone {
            m.start();
        }
        if let Some(d) = &door {
            d.state.lock().clock.start = Some(now);
        }
        let (phase, changed) = (Mutex::new(Phase::Running), Condvar::new());
        Shared { phase, changed, microphone, door, loudest: AtomicI32::new(0), listener }
    }

    /// Tells the thread to end the file.
    pub fn end(&self) {
        *self.phase.lock() = Phase::Over;
        self.changed.notify_all();
    }

    /// Nobody hears and sees any more. What came before is still there.
    fn stop(&self) {
        if let Some(m) = &self.microphone {
            m.stop();
        }
        if let Some(d) = &self.door {
            d.state.lock().clock.start = None;
        }
    }

    /// Pauses or goes on. False when the recording is over.
    pub fn turn(&self, to: Phase, now: i64) -> bool {
        let mut phase = self.phase.lock();
        if *phase == Phase::Over {
            return false;
        }
        if *phase != to {
            *phase = to;
            let runs = to == Phase::Running;
            if let Some(m) = &self.microphone {
                if runs { m.start() } else { m.stop() }
            }
            if let Some(d) = &self.door {
                d.state.lock().clock.turn(runs, now);
            }
            self.changed.notify_all();
        }
        true
    }

    /// Waits while the recording is paused. False when it is over.
    fn goes_on(&self) -> bool {
        let mut phase = self.phase.lock();
        while *phase == Phase::Paused {
            self.changed.wait(&mut phase);
        }
        *phase == Phase::Running
    }
}

/// Gives pictures their place in the film. An app can count the time of its pictures from any moment.
#[derive(Default)]
struct Clock {
    /// When the recording began, in nanoseconds like the others. Without it, pictures are for nobody.
    start: Option<i64>,
    paused: Option<i64>,
    /// The length of all pauses.
    lost: i64,
    /// The time that the first picture had, and when it came.
    first: Option<(i64, i64)>,
    /// The earliest place for the next one.
    next: i64,
}

impl Clock {
    fn turn(&mut self, runs: bool, now: i64) {
        if !runs {
            self.paused = Some(now);
        } else if let Some(since) = self.paused.take() {
            self.lost += now - since;
        }
    }

    /// In microseconds. `None` while nobody records.
    fn place(&mut self, own: Option<i64>, now: i64) -> Option<i64> {
        let start = self.start.filter(|_| self.paused.is_none())?;
        let own = own.unwrap_or(now);
        let (first, came) = *self.first.get_or_insert((own, now));
        let at = came.saturating_sub(start).saturating_add(own.saturating_sub(first));
        let at = (at.saturating_sub(self.lost) / 1000).max(self.next);
        self.next = at.saturating_add(1);
        Some(at)
    }
}

/// The way of pictures from the surface of a recorder to its thread.
pub(super) struct Door {
    pub target: Target,
    state: Mutex<Waiting>,
    came: Condvar,
}

#[derive(Default)]
struct Waiting {
    clock: Clock,
    frames: VecDeque<(Frame, i64)>,
}

impl Door {
    /// `None` when the session has ended.
    pub fn new(vm: &Vm, width: usize, height: usize) -> Option<Arc<Door>> {
        /// An encoder that is too slow misses pictures. The app does not wait for it.
        const MOST: usize = 3;
        let layer = Layer::new(vm, width as i32, height as i32);
        layer.format.store(PRIVATE, Ordering::Relaxed);
        let target = Target::new(vm, &layer)?;
        let door = Arc::new(Door { target, state: Mutex::default(), came: Condvar::new() });
        let (own, clock) = (Arc::downgrade(&door), vm.os().clone());
        *layer.taker.lock() = Some(Arc::new(move |frame| {
            let Some(door) = own.upgrade() else { return };
            let mut s = door.state.lock();
            if let Some(time) = s.clock.place(frame.time(), clock.monotonic_nanos())
                && s.frames.len() < MOST
            {
                s.frames.push_back((frame, time));
                door.came.notify_all();
            }
        }));
        Some(door)
    }

    fn next(&self, wait: Duration) -> Option<(Frame, i64)> {
        let mut s = self.state.lock();
        if s.frames.is_empty() && !wait.is_zero() {
            self.came.wait_for(&mut s, wait);
        }
        s.frames.pop_front()
    }
}

/// The file that gets the packets.
pub(super) enum Out {
    Packed(Box<dyn Output>),
    /// Packets without a container, with the place of the next one.
    Plain(File, u64, Option<usize>),
}

impl Out {
    fn write(&mut self, track: usize, data: &[u8], time: i64, key: bool) -> Result<(), BadMedia> {
        match self {
            Out::Packed(file) => file.write(track, data, time, key),
            Out::Plain(file, at, adts) => {
                let head = adts.map(|code| adts_head(code, data.len()));
                let packet = [head.as_ref().map_or(&[][..], |h| h), data].concat();
                file.write_at(*at, &packet).map_err(|e| BadMedia(e.to_string()))?;
                *at += packet.len() as u64;
                Ok(())
            }
        }
    }

    fn size(&self) -> u64 {
        match self {
            Out::Packed(file) => file.size(),
            Out::Plain(_, at, _) => *at,
        }
    }

    fn finish(self) -> bool {
        match self {
            Out::Packed(file) => file.finish().is_ok(),
            Out::Plain(_, at, _) => at > 0,
        }
    }
}

/// A packet on its way to the file.
struct Packet {
    track: usize,
    data: Vec<u8>,
    time: i64,
    key: bool,
}

/// The packets that wait for the file, which has a thread of its own. A disk can stand still for seconds, and the sound and the pictures
/// go on meanwhile.
#[derive(Default)]
struct Line {
    state: Mutex<InLine>,
    moved: Condvar,
}

#[derive(Default)]
struct InLine {
    packets: VecDeque<Packet>,
    /// Bytes that wait, and bytes in the file.
    waiting: u64,
    written: u64,
    /// No packet comes any more.
    is_over: bool,
    has_failed: bool,
}

impl Line {
    /// Adds a packet. Only when very much waits, this waits too.
    fn put(&self, packet: Packet) -> Result<(), BadMedia> {
        const MOST: u64 = 64 << 20;
        let mut s = self.state.lock();
        while s.waiting > MOST && !s.has_failed {
            self.moved.wait(&mut s);
        }
        if s.has_failed {
            return Err(BadMedia::new("the file cannot be written"));
        }
        s.waiting += packet.data.len() as u64;
        s.packets.push_back(packet);
        self.moved.notify_all();
        Ok(())
    }

    /// Bytes of the file when all that waits is in it.
    fn size(&self) -> u64 {
        let s = self.state.lock();
        s.written + s.waiting
    }

    fn end(&self) {
        self.state.lock().is_over = true;
        self.moved.notify_all();
    }

    /// Writes what comes until the end. None when the file cannot be written.
    fn write_to(&self, mut out: Out) -> Option<Out> {
        loop {
            let mut s = self.state.lock();
            while s.packets.is_empty() && !s.is_over {
                self.moved.wait(&mut s);
            }
            let Some(packet) = s.packets.pop_front() else { return Some(out) };
            drop(s);
            let done = out.write(packet.track, &packet.data, packet.time, packet.key);
            let mut s = self.state.lock();
            s.waiting -= packet.data.len() as u64;
            s.written = out.size();
            s.has_failed = done.is_err();
            self.moved.notify_all();
            if s.has_failed {
                return None;
            }
        }
    }
}

/// The seven bytes before a packet of AAC. `code` has the number of the rate and of the channels.
fn adts_head(code: usize, size: usize) -> [u8; 7] {
    let (rate, channels, all) = (code >> 4, code & 15, size + 7);
    let last = 0x1fu8;
    [
        0xff,
        0xf1,
        (1 << 6 | rate << 2 | channels >> 2) as u8,
        ((channels & 3) << 6 | all >> 11) as u8,
        (all >> 3) as u8,
        ((all & 7) << 5) as u8 | last,
        0xfc,
    ]
}

/// The sound of a recording.
pub(super) struct Voice {
    pub encoder: Box<dyn SoundEncoder>,
    /// The number of its stream in the file.
    pub track: usize,
    pub rate: u32,
    pub channels: usize,
    /// Frames that came from the microphone, and frames in the file.
    heard: u64,
    frames: u64,
    packets: VecDeque<Coded>,
}

impl Voice {
    pub fn new(encoder: Box<dyn SoundEncoder>, track: usize, rate: u32, channels: usize) -> Voice {
        Voice { encoder, track, rate, channels, heard: 0, frames: 0, packets: VecDeque::new() }
    }

    fn time(&self, frames: u64) -> i64 {
        (frames * 1_000_000 / u64::from(self.rate)) as i64
    }

    fn put(&mut self, line: &Line) -> Result<(), BadMedia> {
        while let Some(p) = self.packets.pop_front() {
            let time = self.time(self.frames);
            line.put(Packet { track: self.track, data: p.data, time, key: true })?;
            self.frames += p.frames as u64;
        }
        Ok(())
    }
}

impl Part for Voice {
    fn step(&mut self, shared: &Shared, line: &Line) -> Result<i64, BadMedia> {
        if let Some(microphone) = &shared.microphone {
            let sound: Vec<f32> = bytemuck::pod_collect_to_vec(&microphone.read(1024, Some(BREATH), |_| ()));
            let peak = sound.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            shared.loudest.fetch_max((peak * 32768.0).min(32767.0) as i32, Ordering::Relaxed);
            self.heard += (sound.len() / self.channels) as u64;
            self.encoder.encode(&sound, &mut self.packets)?;
            self.put(line)?;
        }
        Ok(self.time(self.heard))
    }

    fn rest(&mut self, line: &Line) -> Result<(), BadMedia> {
        self.encoder.finish(&mut self.packets)?;
        self.put(line)
    }

    fn has_packets(&self) -> bool {
        self.frames > 0
    }
}

/// The pictures of a recording.
pub(super) struct Film {
    pub encoder: PictureEncoder,
    /// The number of their stream in the file.
    pub track: usize,
    pub door: Arc<Door>,
    /// Place of the last picture, in microseconds.
    last: Option<i64>,
}

impl Film {
    pub fn new(encoder: PictureEncoder, track: usize, door: Arc<Door>) -> Film {
        Film { encoder, track, door, last: None }
    }

    /// Encodes the next picture, and waits for it. False when none came.
    fn draw(&mut self, wait: Duration, line: &Line) -> Result<bool, BadMedia> {
        let Some((frame, time)) = self.door.next(wait) else { return Ok(false) };
        let film = self.encoder.film();
        let picture = to_planar(&frame, film.width, film.height);
        let drawn = self.encoder.encode(&picture)?;
        line.put(Packet { track: self.track, data: drawn.data, time, key: drawn.key })?;
        self.last = Some(time);
        Ok(true)
    }
}

impl Part for Film {
    fn step(&mut self, _: &Shared, line: &Line) -> Result<i64, BadMedia> {
        self.draw(BREATH, line)?;
        Ok(self.last.unwrap_or(0))
    }

    fn rest(&mut self, line: &Line) -> Result<(), BadMedia> {
        while self.draw(Duration::ZERO, line)? {}
        Ok(())
    }

    fn has_packets(&self) -> bool {
        self.last.is_some()
    }
}

/// The sound or the pictures of a recording. Each has a thread, because the sound goes on while a picture takes long.
trait Part {
    /// Takes what is new, and returns the length of the recording in microseconds.
    fn step(&mut self, shared: &Shared, line: &Line) -> Result<i64, BadMedia>;

    /// Puts what is still in the encoder into the file.
    fn rest(&mut self, line: &Line) -> Result<(), BadMedia>;

    fn has_packets(&self) -> bool;
}

/// Everything that the thread needs.
pub(super) struct Work {
    pub voice: Option<Voice>,
    pub film: Option<Film>,
    pub out: Out,
    /// In milliseconds and in bytes. Zero is no limit.
    pub longest: u64,
    pub largest: u64,
}

/// When a recording ends by itself: in milliseconds and in bytes. Zero is no limit.
struct Limits {
    longest: u64,
    largest: u64,
}

impl Limits {
    /// The reason to end, if there is one.
    fn reached(&self, size: u64, time: i64) -> Option<i32> {
        if self.largest > 0 && size >= self.largest {
            Some(TOO_LARGE)
        } else if self.longest > 0 && time as u64 / 1000 >= self.longest {
            Some(TOO_LONG)
        } else {
            None
        }
    }
}

impl Work {
    /// Records until the app ends it or a limit is reached. True when there is a file.
    pub fn run(self, shared: &Shared) -> bool {
        let Work { voice, film, out, longest, largest } = self;
        let (line, limits) = (Line::default(), Limits { longest, largest });
        let end = Mutex::new(None);
        let record = |part: &mut dyn Part| {
            while shared.goes_on() {
                let Ok(time) = part.step(shared, &line) else {
                    shared.end();
                    break;
                };
                if let Some(reason) = limits.reached(line.size(), time) {
                    end.lock().get_or_insert(reason);
                    shared.end();
                }
            }
            shared.stop();
            // A stream without a packet makes the file useless for a player.
            part.rest(&line).is_ok() && part.has_packets()
        };
        let is_done = std::thread::scope(|threads| {
            let named = |name: &str| std::thread::Builder::new().name(name.into());
            let file = named("recorder file").spawn_scoped(threads, || line.write_to(out));
            let file = file.inspect_err(|_| shared.end());
            let pictures = film.map(|mut film| {
                let thread = named("recorder film").spawn_scoped(threads, move || record(&mut film));
                thread.inspect_err(|_| shared.end())
            });
            let has_sound = voice.is_none_or(|mut voice| record(&mut voice));
            let has_pictures = pictures.is_none_or(|thread| match thread {
                Ok(thread) => thread.join().unwrap_or(false),
                Err(_) => false,
            });
            line.end();
            let out = file.ok().and_then(|thread| thread.join().ok().flatten());
            has_sound && has_pictures && out.is_some_and(Out::finish)
        });
        if let Some(reason) = end.into_inner() {
            shared.listener.tell(INFO, reason, 0);
        }
        is_done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file on a disk that stands still at the first packet, and gives an error at the one with the time `bad`.
    struct Slow {
        times: Arc<Mutex<Vec<i64>>>,
        bad: i64,
    }

    impl Output for Slow {
        fn add(&mut self, _: bareapk_media::container::Track) -> Result<usize, BadMedia> {
            Ok(0)
        }

        fn set_config(&mut self, _: usize, _: Vec<Vec<u8>>) {}

        fn write(&mut self, _: usize, _: &[u8], time: i64, _: bool) -> Result<(), BadMedia> {
            if time == 0 {
                std::thread::sleep(Duration::from_secs(1));
            }
            if time == self.bad {
                return Err(BadMedia::new("full"));
            }
            self.times.lock().push(time);
            Ok(())
        }

        fn size(&self) -> u64 {
            self.times.lock().len() as u64 * 10
        }

        fn finish(self: Box<Self>) -> Result<(), BadMedia> {
            Ok(())
        }
    }

    #[test]
    fn nobody_waits_for_a_slow_disk() {
        let (times, line) = (Arc::new(Mutex::new(vec![])), Line::default());
        let packet = |time| Packet { track: 0, data: vec![0; 10], time, key: true };
        let run = |bad: i64, line: &Line| {
            let out = Out::Packed(Box::new(Slow { times: times.clone(), bad }));
            std::thread::scope(|threads| {
                let file = threads.spawn(|| line.write_to(out));
                let start = std::time::Instant::now();
                let all: Vec<_> = (0..5).map(|time| line.put(packet(time))).collect();
                assert!(all.iter().all(Result::is_ok) && start.elapsed() < Duration::from_millis(500));
                assert_eq!(line.size(), 50);
                line.end();
                file.join().unwrap().is_some()
            })
        };
        assert!(run(-1, &line));
        assert_eq!(std::mem::take(&mut *times.lock()), [0, 1, 2, 3, 4]);
        let line = Line::default();
        assert!(!run(2, &line) && line.put(packet(9)).is_err());
        assert_eq!(*times.lock(), [0, 1]);
    }

    #[test]
    fn a_head_has_the_size_of_its_packet() {
        // 44100 Hz has the number 4.
        let head = adts_head(4 << 4 | 2, 1000);
        assert_eq!(head, [0xff, 0xf1, 0x50, 0x80, 125, 0xff, 0xfc]);
    }

    #[test]
    fn pictures_have_their_place_in_the_film() {
        let mut c = Clock::default();
        assert_eq!(c.place(None, 5_000), None);
        c.start = Some(10_000);
        // It came 7 microseconds after the start, and its own time counts from there.
        assert_eq!(c.place(Some(1_000_000), 17_000), Some(7));
        assert_eq!(c.place(Some(1_040_000), 90_000), Some(47));
        c.turn(false, 100_000);
        assert_eq!(c.place(Some(1_080_000), 101_000), None);
        c.turn(true, 160_000);
        assert_eq!(c.place(Some(1_140_000), 170_000), Some(87));
        // Two pictures at once stay in their order.
        assert_eq!(c.place(Some(1_140_000), 170_001), Some(88));
    }
}
