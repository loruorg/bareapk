//! Plays many sounds at once. The loudspeaker of the computer takes the sum. Without one the time runs on in the same way, so
//! that an app cannot tell the difference.

mod dynamics;
mod effects;
mod resample;
mod room;
mod shape;
mod speaker;
mod stretch;
mod tap;
mod track;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

pub use dynamics::{Band, Press, Side, Slope};
pub use effects::{BANDS, Effects, Settings};
pub use resample::{Frame, Resampler};
pub use room::Room;
pub use shape::{Between, Curve, Shaper};
use speaker::{Open, Speaker};
pub use tap::Tap;
use tap::Taps;
use track::Output;
#[cfg(test)]
use track::Status;
pub use track::{Event, Format, Options, Track};

use crate::device;

/// Frames for each second of the sum.
pub const RATE: u32 = 48_000;
/// Kinds of sounds that have a volume of their own.
pub const GROUPS: usize = 16;
/// Frames that are mixed together.
const BLOCK: usize = 480;
const TICK: Duration = Duration::from_millis(10);
/// The loudspeaker is given back when nothing has played for this long.
const LINGER: Duration = Duration::from_secs(3);

struct Inner {
    tracks: Vec<Weak<Track>>,
    /// Something has started since the thread looked last.
    woken: bool,
    running: bool,
    ended: bool,
}

/// How often the sound broke off and went on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gaps {
    /// The app gave its sound too late.
    pub app: u32,
    /// The computer was too busy to bring the sound to the loudspeaker.
    pub speaker: u32,
}

#[derive(Default)]
struct Counts {
    app: AtomicU32,
    speaker: Arc<AtomicU32>,
}

impl Counts {
    fn now(&self) -> Gaps {
        Gaps { app: self.app.load(Ordering::Relaxed), speaker: self.speaker.load(Ordering::Relaxed) }
    }
}

/// What a mixer asks from the program that has it.
pub struct Host {
    /// The sound goes to the loudspeaker of the computer. It is opened when something plays.
    pub audible: bool,
    /// Called at the start of each thread that brings sound to the loudspeaker, for example to let it run before others.
    pub prepare: fn(),
    /// Called once, some time after the first gap.
    pub tell: Box<dyn Fn(Gaps) + Send + Sync>,
}

impl Default for Host {
    fn default() -> Host {
        Host { audible: false, prepare: || (), tell: Box::new(|_| ()) }
    }
}

pub(crate) struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
    /// The volumes of the groups, as the bits of a float.
    levels: [AtomicU32; GROUPS],
    /// By the number of the audio session.
    effects: Mutex<HashMap<i32, Weak<Effects>>>,
    has_effects: AtomicBool,
    taps: Taps,
    gaps: Counts,
    host: Host,
    open: Open,
}

/// The mixer of a session. Its thread runs while something plays.
pub struct Mixer(Arc<Shared>);

impl Mixer {
    /// `audible` asks for the loudspeaker of the computer. It is opened when something plays.
    pub fn new(audible: bool) -> Mixer {
        Mixer::with(Host { audible, ..Host::default() })
    }

    pub fn with(host: Host) -> Mixer {
        Mixer::over(device::open_with, host)
    }

    fn over(open: Open, host: Host) -> Mixer {
        let inner = Inner { tracks: Vec::new(), woken: false, running: false, ended: false };
        Mixer(Arc::new(Shared {
            inner: Mutex::new(inner),
            changed: Condvar::new(),
            levels: [const { AtomicU32::new(1.0f32.to_bits()) }; GROUPS],
            effects: Mutex::default(),
            has_effects: AtomicBool::new(false),
            taps: Taps::default(),
            gaps: Counts::default(),
            host,
            open,
        }))
    }

    /// A track that somebody fills while it plays.
    pub fn stream(&self, options: Options) -> Arc<Track> {
        self.add(Track::stream(options, Arc::downgrade(&self.0)))
    }

    /// A track with all of its sound.
    pub fn clip(&self, options: Options, data: Arc<[u8]>) -> Arc<Track> {
        self.add(Track::clip(options, data, Arc::downgrade(&self.0)))
    }

    fn add(&self, track: Track) -> Arc<Track> {
        let track = Arc::new(track);
        let mut inner = self.0.inner.lock();
        inner.tracks.retain(|t| t.strong_count() > 0);
        inner.tracks.push(Arc::downgrade(&track));
        track
    }

    /// The volume of a group, from 0 to 1.
    pub fn set_level(&self, group: usize, level: f32) {
        if let Some(l) = self.0.levels.get(group) {
            l.store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }

    /// The effects for the sound of an audio session. They hold as long as somebody keeps them.
    pub fn effects(&self, session: i32) -> Arc<Effects> {
        let mut all = self.0.effects.lock();
        all.retain(|_, e| e.strong_count() > 0);
        let known = all.get(&session).and_then(Weak::upgrade);
        let effects = known.unwrap_or_default();
        all.insert(session, Arc::downgrade(&effects));
        self.0.has_effects.store(true, Ordering::Release);
        effects
    }

    /// All sound goes there from now on, and not to the loudspeaker.
    pub fn tap(&self) -> Tap {
        self.0.taps.add()
    }

    /// The gaps in all sound since the start.
    pub fn gaps(&self) -> Gaps {
        self.0.gaps.now()
    }

    /// For a thread that makes the sound of a track.
    pub(crate) fn prepare_thread(&self) {
        if self.0.host.audible {
            (self.0.host.prepare)();
        }
    }

    /// True while something of a group plays.
    pub fn is_group_active(&self, group: usize) -> bool {
        self.0.tracks().iter().any(|t| t.group == group && t.is_active())
    }

    /// True while something plays.
    pub fn is_active(&self) -> bool {
        self.0.tracks().iter().any(|t| t.is_active())
    }
}

impl AsRef<Mixer> for Mixer {
    fn as_ref(&self) -> &Mixer {
        self
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.0.inner.lock().ended = true;
        self.0.changed.notify_all();
    }
}

impl Shared {
    fn tracks(&self) -> Vec<Arc<Track>> {
        self.inner.lock().tracks.iter().filter_map(Weak::upgrade).collect()
    }

    /// Something plays now, so the thread must run.
    pub fn wake(self: &Arc<Self>) {
        let mut inner = self.inner.lock();
        inner.woken = true;
        if !inner.running && !inner.ended {
            let own = self.clone();
            // Without a thread the sound stands still, which the app sees as a loudspeaker that is busy.
            inner.running = std::thread::Builder::new().name("mixer".into()).spawn(move || own.run()).is_ok();
        }
        drop(inner);
        self.changed.notify_all();
    }

    fn effects_of(&self, t: &Track) -> Option<Arc<Effects>> {
        let any = self.has_effects.load(Ordering::Acquire);
        if !any {
            return None;
        }
        let all = self.effects.lock();
        // Number 0 stands for all sound.
        [t.session(), 0].iter().find_map(|n| all.get(n).and_then(Weak::upgrade))
    }

    /// Mixes the next frames. `tracks` keeps its memory for the next call, because the thread of a loudspeaker must not wait for
    /// the allocator.
    fn render(&self, out: &mut [Frame], heard: bool, tracks: &mut Vec<Arc<Track>>) {
        let mut block = [[0.0; 2]; BLOCK];
        let now = Instant::now();
        let is_tapped = self.taps.listen();
        let heard = heard || is_tapped;
        tracks.extend(self.inner.lock().tracks.iter().filter_map(Weak::upgrade));
        for part in out.chunks_mut(BLOCK) {
            part.fill([0.0; 2]);
            for t in tracks.iter() {
                let level = f32::from_bits(self.levels[t.group.min(GROUPS - 1)].load(Ordering::Relaxed));
                // Nobody hears the difference without a loudspeaker, but somebody can look at the sound.
                let effects = self.effects_of(t).filter(|e| heard || e.is_watched());
                t.play(part, &mut block, Output { level, heard, effects }, now);
            }
            for v in part.iter_mut().flatten() {
                *v = v.clamp(-1.0, 1.0);
            }
        }
        if is_tapped {
            self.taps.give(out);
            out.fill([0.0; 2]);
        }
        tracks.clear();
    }

    fn run(self: Arc<Self>) {
        let mut speaker = Speaker::new();
        let mut told = self.gaps.now() != Gaps::default();
        let mut tracks = Vec::new();
        let mut next = Instant::now();
        let mut last = Instant::now();
        let mut silent = [[0.0; 2]; BLOCK];
        loop {
            let active = self.tracks().iter().any(|t| t.is_active());
            let mut inner = self.inner.lock();
            if inner.ended {
                return;
            }
            let woken = std::mem::take(&mut inner.woken);
            if active || woken {
                last = Instant::now();
            } else if last.elapsed() > LINGER {
                // The next start makes a new thread.
                inner.running = false;
                return;
            }
            drop(inner);
            // A computer without a loudspeaker is like one that nobody hears.
            let asks = self.host.audible && speaker.asks(&self);
            let mut inner = self.inner.lock();
            if inner.woken || inner.ended {
                continue;
            }
            if asks {
                self.changed.wait_for(&mut inner, Duration::from_millis(500));
                drop(inner);
                let gaps = self.gaps.now();
                if !told && gaps != Gaps::default() {
                    told = true;
                    (self.host.tell)(gaps);
                }
                continue;
            }
            if !active {
                // What has called may play since the look at the tracks, and it does not call again.
                if !woken {
                    self.changed.wait_for(&mut inner, LINGER);
                }
                next = Instant::now();
                continue;
            }
            drop(inner);
            let now = Instant::now();
            next += TICK;
            if next > now {
                std::thread::sleep(next - now);
            } else if now - next > Duration::from_millis(200) {
                // The computer slept. The time that is gone does not play now.
                next = now;
            }
            self.render(&mut silent, false, &mut tracks);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm::Sample;

    fn format(rate: u32) -> Format {
        Format { rate, places: 3, sample: Sample::I16 }
    }

    fn options(rate: u32, frames: usize) -> Options {
        Options { format: format(rate), frames, group: 3, listener: None }
    }

    fn frames(n: usize, v: i16) -> Vec<u8> {
        (0..2 * n).flat_map(|_| v.to_ne_bytes()).collect()
    }

    #[test]
    fn a_stream_begins_when_it_is_full_and_ends_empty() {
        let mixer = Mixer::new(false);
        let t = mixer.stream(options(RATE, 1000));
        let mut out = [[0.0; 2]; 400];
        assert_eq!(t.write(&frames(600, 8192), None), 2400);
        t.state.lock().status = Status::for_test();
        mixer.0.render(&mut out, true, &mut Vec::new());
        assert_eq!((t.position(), out[0]), (0, [0.0; 2]));
        // Not more than the buffer has room for, and no wait with a time of zero.
        assert_eq!(t.write(&frames(600, 8192), Some(Duration::ZERO)), 1600);
        mixer.0.render(&mut out, true, &mut Vec::new());
        assert_eq!((t.position(), out[399]), (400, [0.25; 2]));
        for _ in 0..3 {
            mixer.0.render(&mut out, true, &mut Vec::new());
        }
        assert_eq!((t.position(), t.underruns(), out[300]), (1000, 1, [0.0; 2]));
        t.stop();
        mixer.0.render(&mut out, true, &mut Vec::new());
        assert_eq!((t.position(), t.is_playing()), (0, false));
    }

    #[test]
    fn a_tap_takes_the_sound_from_the_loudspeaker() {
        let mixer = Mixer::new(false);
        let t = mixer.stream(options(RATE, 4000));
        t.write(&frames(4000, 8192), None);
        t.state.lock().status = Status::for_test();
        let tap = mixer.tap();
        let mut out = [[1.0; 2]; 1000];
        mixer.0.render(&mut out, false, &mut Vec::new());
        assert_eq!(out, [[0.0; 2]; 1000]);
        tap.add_to(&mut out);
        assert_eq!((t.position(), out[999]), (1000, [0.25; 2]));
        drop(tap);
        mixer.0.render(&mut out, true, &mut Vec::new());
        assert_eq!((t.position(), out[999]), (2000, [0.25; 2]));
    }

    #[test]
    fn an_app_that_was_late_gets_more_room() {
        let mixer = Mixer::new(false);
        let t = mixer.stream(options(RATE, BLOCK));
        let write = |n: usize| t.write(&frames(n, 8192), Some(Duration::ZERO)) / 4;
        let turn = || mixer.0.render(&mut [[0.0; 2]; BLOCK], true, &mut Vec::new());
        assert_eq!(write(9000), BLOCK);
        t.state.lock().status = Status::for_test();
        // Beside its buffer it has 20 ms, and more when it comes late. It does not see that.
        assert_eq!(t.state.lock().spare, 960);
        for (gaps, spare) in [1920, 3840, 3840].into_iter().enumerate() {
            turn();
            assert_eq!(write(9000), BLOCK + spare, "after {gaps} gaps");
            assert_eq!((t.limit(), t.capacity(), mixer.gaps().app), (BLOCK, BLOCK, gaps as u32));
            for _ in 0..(BLOCK + spare) / BLOCK {
                turn();
            }
            assert_eq!(t.underruns(), gaps as u32);
            turn();
            assert_eq!((t.underruns(), write(BLOCK)), (gaps as u32 + 1, BLOCK));
        }
        // It is on time as long as a quarter waits.
        let on_time = mixer.stream(options(RATE, 4 * BLOCK));
        let give = || on_time.write(&frames(9000, 1), Some(Duration::ZERO)) / 4;
        give();
        on_time.state.lock().status = Status::for_test();
        t.pause();
        for _ in 0..8 {
            turn();
            turn();
            give();
        }
        assert_eq!(on_time.state.lock().spare, 960);
        t.state.lock().status = Status::for_test();
        // The sound was over, and another one begins.
        turn();
        turn();
        t.state.lock().starved = Instant::now().checked_sub(Duration::from_millis(300));
        write(BLOCK);
        assert_eq!((t.underruns(), mixer.gaps().app), (4, 3));
    }

    #[test]
    fn a_sound_begins_with_more_than_its_first_block() {
        let mixer = Mixer::new(false);
        let turn = || mixer.0.render(&mut [[0.0; 2]; BLOCK], true, &mut Vec::new());
        let new = || {
            let t = mixer.stream(options(RATE, 4 * BLOCK));
            t.begin_soon();
            t.state.lock().status = Status::for_test();
            t.write(&frames(BLOCK, 8192), Some(Duration::ZERO));
            turn();
            assert_eq!(t.position(), 0);
            t
        };
        let t = new();
        t.write(&frames(BLOCK, 8192), Some(Duration::ZERO));
        turn();
        assert_eq!(t.position(), BLOCK as u64);
        // A sound that is only so short plays too.
        let t = new();
        std::thread::sleep(Duration::from_millis(25));
        turn();
        assert_eq!((t.position(), mixer.gaps().app), (BLOCK as u64, 0));
    }

    #[test]
    fn a_pause_ends_the_time_of_the_last_sound() {
        let mixer = Mixer::new(false);
        let t = mixer.stream(options(RATE, 1000));
        t.write(&frames(1000, 1), None);
        t.state.lock().status = Status::for_test();
        mixer.0.render(&mut [[0.0; 2]; 1000], true, &mut Vec::new());
        t.pause();
        assert_eq!(t.stamp().map(|s| s.0), Some(1000));
        // Nothing has played since, so nobody can tell from it what plays now.
        t.start();
        assert_eq!((t.position(), t.stamp()), (1000, None));
    }

    #[test]
    fn a_clip_repeats_its_part() {
        let mixer = Mixer::new(false);
        let mut data = frames(100, 0);
        data.extend(frames(100, 16384));
        let t = mixer.clip(options(RATE, 0), data.into());
        t.set_loop(100, 200, 2);
        t.state.lock().status = Status::for_test();
        let mut out = [[0.0; 2]; 450];
        mixer.0.render(&mut out, true, &mut Vec::new());
        assert_eq!((out[99], out[100], out[399], out[400]), ([0.0; 2], [0.5; 2], [0.5; 2], [0.0; 2]));
        assert!(!t.is_playing());
        assert_eq!(t.position(), 400);
    }

    #[test]
    fn time_passes_without_a_loudspeaker() {
        let mixer = Mixer::new(false);
        let told = Arc::new(Mutex::new(Vec::new()));
        let list = told.clone();
        let listener: Box<dyn Fn(Event) + Send + Sync> = Box::new(move |e| list.lock().push(e));
        let t = mixer.stream(Options { listener: Some(listener), ..options(16_000, 1600) });
        t.set_marker(Some(800));
        t.set_period(1000);
        t.start();
        let start = Instant::now();
        // 0.3 s of sound, and the buffer has 0.1 s.
        assert_eq!(t.write(&frames(4800, 100), None), 19_200);
        let took = start.elapsed().as_secs_f64();
        assert!((0.15..0.6).contains(&took), "{took}");
        t.stop();
        while t.is_playing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        use Event::*;
        assert_eq!(*told.lock(), [Marker, Period, Period, Period, Period, End]);
        assert!(!mixer.is_active());
    }

    /// Asks for sound during its first half second.
    struct Short(Arc<AtomicBool>);

    impl device::Device for Short {
        fn is_lost(&self) -> bool {
            false
        }
    }

    impl Drop for Short {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn the_sound_goes_on_when_the_server_stands_still() {
        let audible = || Host { audible: true, ..Host::default() };
        let play = |open: Open| {
            let mixer = Mixer::over(open, audible());
            let t = mixer.stream(options(16_000, 1600));
            t.start();
            let start = Instant::now();
            // 2 s of sound, and the buffer has 0.1 s.
            assert_eq!(t.write(&frames(32_000, 100), None), 128_000);
            start.elapsed().as_secs_f64()
        };
        // It does not answer for a long time.
        let late = play(|_, _, _| {
            std::thread::sleep(Duration::from_secs(20));
            Err(device::NoDevice("too late".into()))
        });
        assert!((1.5..6.0).contains(&late), "{late}");
        // It stops in the middle, and so does each one after it.
        let short = play(|_, mut fill, _| {
            let over = Arc::new(AtomicBool::new(false));
            let end = over.clone();
            std::thread::spawn(move || {
                for _ in 0..50 {
                    if !end.load(Ordering::Relaxed) {
                        fill(&mut [[0.0; 2]; BLOCK]);
                        std::thread::sleep(TICK);
                    }
                }
            });
            Ok(Box::new(Short(over)))
        });
        assert!((2.5..12.0).contains(&short), "{short}");
        // It stands still for 2 s and goes on. Nobody opens another one, and the app does not wait for it.
        static OPENED: AtomicU32 = AtomicU32::new(0);
        let mixer = Mixer::over(
            |_, mut fill, _| {
                OPENED.fetch_add(1, Ordering::Relaxed);
                std::thread::spawn(move || {
                    for turn in 0..500 {
                        fill(&mut [[0.0; 2]; BLOCK]);
                        std::thread::sleep(if turn == 20 { Duration::from_secs(2) } else { TICK });
                    }
                });
                Ok(Box::new(Short(Arc::default())))
            },
            audible(),
        );
        let t = mixer.stream(options(16_000, 1600));
        t.start();
        assert_eq!(t.write(&frames(48_000, 100), None), 192_000);
        assert!(t.state.lock().is_heard);
        assert_eq!(OPENED.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn effects_change_the_tracks_of_their_session() {
        let mixer = Mixer::new(false);
        let tracks = [7, 8].map(|session| {
            let t = mixer.stream(options(RATE, 1000));
            t.set_session(session);
            t.write(&frames(1000, 1638), None);
            t.state.lock().status = Status::for_test();
            t
        });
        let effects = mixer.effects(7);
        effects.set(Settings { gain: 6.02, ..Settings::default() });
        let mut out = [[0.0; 2]; 400];
        mixer.0.render(&mut out, true, &mut Vec::new());
        // One is twice as loud, and the other one is as before.
        assert!((out[399][0] - 0.15).abs() < 1e-3, "{}", out[399][0]);
        drop(effects);
        mixer.0.render(&mut out, true, &mut Vec::new());
        assert!((out[399][0] - 0.1).abs() < 1e-3);
        assert_eq!(tracks[0].session(), 7);
        // Somebody who watches the session sees its sound, also without a loudspeaker.
        let effects = mixer.effects(8);
        effects.watch(true);
        mixer.0.render(&mut out[..100], false, &mut Vec::new());
        let seen = effects.last(300);
        assert!(seen[..200].iter().all(|v| *v == 0.0) && seen[200..].iter().all(|v| (v - 0.05).abs() < 1e-3));
        effects.watch(false);
        assert_eq!(effects.last(2), [0.0; 2]);
    }

    #[test]
    fn a_pause_frees_a_writer() {
        let mixer = Mixer::new(false);
        let t = mixer.stream(options(8000, 800));
        t.start();
        let writer = t.clone();
        let thread = std::thread::spawn(move || writer.write(&frames(80_000, 1), None));
        std::thread::sleep(Duration::from_millis(50));
        t.pause();
        let done = thread.join().unwrap();
        assert!((3200..32_000).contains(&done), "{done}");
        t.flush();
        assert_eq!((t.position(), t.write(&frames(10, 1), None)), (0, 40));
    }
}
