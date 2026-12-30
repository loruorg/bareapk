//! Effects that change the sound of an audio session: an equalizer, more bass, more loudness, more distance between the
//! sides, and a room.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::RATE;
use super::dynamics::{Dynamics, Side};
use super::resample::Frame;
use super::room::{Echoes, Room};

/// The middle of each band of the equalizer, in Hz.
pub const BANDS: [f32; 5] = [60.0, 230.0, 910.0, 3600.0, 14_000.0];
/// How wide a band is: lower numbers are wider.
const WIDTH: f32 = 0.7;
/// The bass is everything below this, in Hz.
const BASS: f32 = 150.0;
/// The sides stay as they are below this, in Hz, because nobody hears where low tones come from.
const MIDDLE: f32 = 250.0;

/// What the effects do. The defaults change nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Settings {
    /// Decibels for each band of the equalizer, for the bass, and for everything.
    pub bands: [f32; BANDS.len()],
    pub bass: f32,
    pub gain: f32,
    /// How much further the sides are away from each other, from 0 to 1.
    pub wide: f32,
    pub room: Option<Room>,
    /// Only the echoes of the room go on, for a track that sends a part of its sound there.
    pub only_echoes: bool,
}

/// The settings of a session. The tracks look at them for each block.
#[derive(Default)]
pub struct Effects {
    settings: Mutex<Settings>,
    /// What happens to parts of the spectrum on both sides.
    dynamics: Mutex<Option<[Side; 2]>>,
    version: AtomicU64,
    /// How many want to see the sound.
    watchers: AtomicU32,
    seen: Mutex<Seen>,
}

/// The last sound, both sides together.
#[derive(Default)]
struct Seen {
    frames: VecDeque<f32>,
    /// When the last of it came.
    time: Option<Instant>,
}

/// Frames that are kept for those who watch.
const KEPT: usize = 2048;
/// Sound that is older than this is over.
const FRESH: Duration = Duration::from_millis(200);

impl Effects {
    pub fn set(&self, settings: Settings) {
        *self.settings.lock() = settings;
        self.version.fetch_add(1, Ordering::Release);
    }

    /// Changes parts of the spectrum too, which makes the sound late by some milliseconds.
    pub fn set_dynamics(&self, sides: Option<[Side; 2]>) {
        // Sides that change nothing need no work.
        let sides = sides.filter(|sides| sides.iter().any(|s| *s != Side::default()));
        let mut now = self.dynamics.lock();
        if *now != sides {
            *now = sides;
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    /// Starts to keep the last sound for one more who watches it, or ends that.
    pub fn watch(&self, on: bool) {
        if on {
            self.watchers.fetch_add(1, Ordering::AcqRel);
        } else if self.watchers.fetch_sub(1, Ordering::AcqRel) == 1 {
            *self.seen.lock() = Seen::default();
        }
    }

    pub(super) fn is_watched(&self) -> bool {
        self.watchers.load(Ordering::Acquire) > 0
    }

    pub(super) fn show(&self, frames: &[Frame], volume: [f32; 2], now: Instant) {
        let mut seen = self.seen.lock();
        seen.frames.extend(frames.iter().map(|f| (f[0] * volume[0] + f[1] * volume[1]) / 2.0));
        let old = seen.frames.len().saturating_sub(KEPT);
        seen.frames.drain(..old);
        seen.time = Some(now);
    }

    /// The last frames of the sound, up to 2048, the oldest first. Silence when nothing plays.
    pub fn last(&self, count: usize) -> Vec<f32> {
        let mut out = vec![0.0; count];
        let seen = self.seen.lock();
        if seen.time.is_some_and(|t| t.elapsed() < FRESH) {
            // The newest one goes to the end.
            out.iter_mut().rev().zip(seen.frames.iter().rev()).for_each(|(o, f)| *o = *f);
        }
        out
    }
}

/// A filter with two old values on each side of it.
#[derive(Clone, Copy, Debug)]
struct Filter {
    /// The factors of the input and of the output.
    b: [f32; 3],
    a: [f32; 2],
    kept: [[f32; 2]; 2],
}

impl Filter {
    fn new(b: [f32; 3], a: [f32; 3]) -> Filter {
        Filter { b: b.map(|v| v / a[0]), a: [a[1] / a[0], a[2] / a[0]], kept: [[0.0; 2]; 2] }
    }

    /// Raises or lowers what is near a frequency.
    fn peak(at: f32, width: f32, gain: f32) -> Filter {
        let (w, amplitude) = (std::f32::consts::TAU * at / RATE as f32, 10f32.powf(gain / 40.0));
        let alpha = w.sin() / (2.0 * width);
        let middle = -2.0 * w.cos();
        let (more, less) = (alpha * amplitude, alpha / amplitude);
        Filter::new([1.0 + more, middle, 1.0 - more], [1.0 + less, middle, 1.0 - less])
    }

    /// Raises or lowers all that is below a frequency.
    fn low(at: f32, gain: f32) -> Filter {
        let (w, a) = (std::f32::consts::TAU * at / RATE as f32, 10f32.powf(gain / 40.0));
        let (cos, root) = (w.cos(), 2.0 * a.sqrt() * w.sin() * std::f32::consts::FRAC_1_SQRT_2);
        let (up, down) = (a + 1.0, a - 1.0);
        Filter::new(
            [a * (up - down * cos + root), 2.0 * a * (down - up * cos), a * (up - down * cos - root)],
            [up + down * cos + root, -2.0 * (down + up * cos), up + down * cos - root],
        )
    }

    #[inline]
    fn run(&mut self, frame: &mut Frame) {
        for (v, kept) in frame.iter_mut().zip(&mut self.kept) {
            let out = self.b[0] * *v + kept[0];
            kept[0] = self.b[1] * *v - self.a[0] * out + kept[1];
            kept[1] = self.b[2] * *v - self.a[1] * out;
            *v = out;
        }
    }
}

/// The effects as one track has them.
#[derive(Default)]
pub(super) struct Chain {
    version: Option<u64>,
    filters: Vec<Filter>,
    dynamics: Option<Box<Dynamics>>,
    gain: f32,
    wide: f32,
    /// The low tones of the difference between the sides.
    low: f32,
    echoes: Option<Box<Echoes>>,
    only_echoes: bool,
}

impl Chain {
    pub fn run(&mut self, effects: &Effects, frames: &mut [Frame]) {
        let version = effects.version.load(Ordering::Acquire);
        if self.version != Some(version) {
            self.version = Some(version);
            self.build(&effects.settings.lock());
            let sides = effects.dynamics.lock();
            if self.dynamics.as_ref().map(|d| d.settings()) != sides.as_ref() {
                self.dynamics = sides.as_ref().map(|s| Box::new(Dynamics::new(s)));
            }
        }
        for f in &mut self.filters {
            frames.iter_mut().for_each(|frame| f.run(frame));
        }
        if let Some(dynamics) = &mut self.dynamics {
            dynamics.run(frames);
        }
        if self.wide > 0.0 {
            let part = std::f32::consts::TAU * MIDDLE / RATE as f32;
            for frame in &mut *frames {
                let side = (frame[0] - frame[1]) / 2.0;
                self.low += (side - self.low) * part;
                let more = (side - self.low) * self.wide;
                *frame = [frame[0] + more, frame[1] - more];
            }
        }
        match &mut self.echoes {
            Some(echoes) => echoes.run(frames, self.only_echoes),
            None if self.only_echoes => frames.fill([0.0; 2]),
            None => (),
        }
        if self.gain != 1.0 {
            // Loud parts are pressed together, so that they do not break.
            frames.iter_mut().flatten().for_each(|v| *v = soft(*v * self.gain));
        }
    }

    fn build(&mut self, s: &Settings) {
        let near = |v: f32| v.abs() < 0.05;
        let bands = BANDS.iter().zip(s.bands).filter(|(_, gain)| !near(*gain));
        let mut filters: Vec<Filter> = bands.map(|(at, gain)| Filter::peak(*at, WIDTH, gain)).collect();
        if !near(s.bass) {
            filters.push(Filter::low(BASS, s.bass));
        }
        // The same filter goes on where the old one was.
        if filters.len() == self.filters.len() {
            filters.iter_mut().zip(&self.filters).for_each(|(new, old)| new.kept = old.kept);
        }
        self.filters = filters;
        self.gain = if near(s.gain) { 1.0 } else { 10f32.powf(s.gain / 20.0) };
        (self.wide, self.only_echoes) = (s.wide, s.only_echoes);
        // The echoes of a room that stays go on.
        if self.echoes.as_ref().map(|e| *e.room()) != s.room {
            self.echoes = s.room.map(|room| Box::new(Echoes::new(room)));
        }
    }
}

/// Goes on straight to 0.7 and then turns towards 1.
fn soft(v: f32) -> f32 {
    const KNEE: f32 = 0.7;
    let size = v.abs();
    if size <= KNEE {
        return v;
    }
    let over = (size - KNEE) / (1.0 - KNEE);
    (KNEE + (1.0 - KNEE) * over / (1.0 + over)).copysign(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much louder a tone gets, in decibels.
    fn gain(settings: Settings, at: f32) -> f32 {
        let effects = Effects::default();
        effects.set(settings);
        let mut chain = Chain::default();
        let tone = |n: usize| 0.1 * (std::f32::consts::TAU * at * n as f32 / RATE as f32).sin();
        let mut frames: Vec<Frame> = (0..48_000).map(|n| [tone(n); 2]).collect();
        frames.chunks_mut(480).for_each(|part| chain.run(&effects, part));
        let power = |v: &mut dyn Iterator<Item = f32>| v.map(|v| v * v).sum::<f32>();
        let (old, new) =
            (power(&mut (24_000..48_000).map(tone)), power(&mut frames[24_000..].iter().map(|f| f[1])));
        10.0 * (new / old).log10()
    }

    #[test]
    fn a_band_changes_its_own_tones() {
        let mut s = Settings::default();
        s.bands[2] = 10.0;
        assert!((gain(s, 910.0) - 10.0).abs() < 0.2, "{}", gain(s, 910.0));
        assert!(gain(s, 60.0).abs() < 0.5 && gain(s, 14_000.0).abs() < 0.5);
        s.bands[2] = -15.0;
        assert!((gain(s, 910.0) + 15.0).abs() < 0.3);
        assert_eq!(gain(Settings::default(), 910.0), 0.0);
    }

    #[test]
    fn the_spectrum_is_changed_until_the_end() {
        let effects = Effects::default();
        let quiet = Side { gain: -20.0, ..Side::default() };
        effects.set_dynamics(Some([quiet, Side::default()]));
        let mut chain = Chain::default();
        let mut frames = [[0.5; 2]; 2048];
        chain.run(&effects, &mut frames);
        assert!((frames[2047][0] - 0.05).abs() < 1e-3 && (frames[2047][1] - 0.5).abs() < 1e-3);
        effects.set_dynamics(Some(Default::default()));
        frames.fill([0.5; 2]);
        chain.run(&effects, &mut frames);
        assert!(chain.dynamics.is_none() && frames == [[0.5; 2]; 2048]);
    }

    #[test]
    fn sides_go_further_away() {
        let effects = Effects::default();
        effects.set(Settings { wide: 1.0, ..Settings::default() });
        let mut chain = Chain::default();
        let tone = |n: usize| 0.1 * (std::f32::consts::TAU * 2000.0 * n as f32 / RATE as f32).sin();
        // A sound on the left, and one in the middle.
        let mut left: Vec<Frame> = (0..4800).map(|n| [tone(n), 0.0]).collect();
        chain.run(&effects, &mut left);
        let power = |side: usize| left[2400..].iter().map(|f| f[side] * f[side]).sum::<f32>();
        assert!((2.0..2.5).contains(&(power(0) / 0.01 / 1200.0)), "{}", power(0));
        assert!((0.2..0.3).contains(&(power(1) / 0.01 / 1200.0)), "{}", power(1));
        let mut middle: Vec<Frame> = (0..480).map(|n| [tone(n); 2]).collect();
        Chain::default().run(&effects, &mut middle);
        assert!(middle.iter().enumerate().all(|(n, f)| *f == [tone(n); 2]));
    }

    #[test]
    fn a_room_that_is_off_sends_nothing_back() {
        let effects = Effects::default();
        let mut chain = Chain::default();
        let room =
            Room { time: 1.0, high: 0.5, near: 1.0, near_after: 0.0, far: 1.0, far_after: 0.0, size: 1.0 };
        effects.set(Settings { room: Some(room), only_echoes: true, ..Settings::default() });
        let mut frames = [[0.5; 2]; 480];
        chain.run(&effects, &mut frames);
        assert!(frames[1][0] > 0.1);
        effects.set(Settings { only_echoes: true, ..Settings::default() });
        chain.run(&effects, &mut frames);
        assert_eq!(frames, [[0.0; 2]; 480]);
    }

    #[test]
    fn bass_and_loudness_raise_the_sound() {
        let bass = Settings { bass: 9.0, ..Settings::default() };
        assert!(
            (gain(bass, 30.0) - 9.0).abs() < 0.5 && gain(bass, 5000.0).abs() < 0.3,
            "{}",
            gain(bass, 30.0)
        );
        let loud = Settings { gain: 12.0, ..Settings::default() };
        assert!((gain(loud, 1000.0) - 12.0).abs() < 0.2);
        assert!(soft(9.0) < 1.0 && soft(-9.0) > -1.0 && soft(0.5) == 0.5);
    }
}
