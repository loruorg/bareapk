//! Plays notes with two sine waves for each: one bends the other, which gives the overtones of an instrument.

use std::f32::consts::TAU;

use super::score::Event;

/// Frames that are made at once. Between them nothing changes but the waves.
pub const STEP: usize = 64;
/// Notes that sound at the same time. When there are more, the quietest one ends.
const VOICES: usize = 48;
/// The channel whose keys are drums.
const DRUMS: usize = 9;
/// All of a loud piece together stays below the limit most of the time.
const LOUDNESS: f32 = 0.22;

/// How an instrument sounds. Times are in seconds.
#[derive(Clone, Copy, Debug)]
struct Tone {
    /// Frequency of the second wave, as a multiple of the first.
    ratio: f32,
    /// How many overtones there are at the start, and how fast they go.
    bright: f32,
    dull: f32,
    attack: f32,
    decay: f32,
    /// How loud a held key is after the decay.
    hold: f32,
    release: f32,
}

const fn tone(ratio: f32, bright: f32, dull: f32, [attack, decay, hold, release]: [f32; 4]) -> Tone {
    Tone { ratio, bright, dull, attack, decay, hold, release }
}

/// One for each group of eight instruments of the General MIDI list.
const GROUPS: [Tone; 16] = [
    // Pianos, bells, organs, guitars.
    tone(1.0, 1.6, 0.5, [0.002, 1.4, 0.0, 0.15]),
    tone(3.5, 1.2, 0.3, [0.001, 0.9, 0.0, 0.4]),
    tone(2.0, 0.9, 1e3, [0.01, 0.1, 0.9, 0.05]),
    tone(1.0, 2.2, 0.25, [0.002, 1.1, 0.0, 0.1]),
    // Basses, strings, choirs, brass.
    tone(1.0, 1.8, 0.2, [0.004, 0.7, 0.3, 0.08]),
    tone(1.0, 1.0, 1e3, [0.08, 0.3, 0.85, 0.2]),
    tone(1.0, 0.8, 1e3, [0.1, 0.3, 0.9, 0.3]),
    tone(1.0, 2.4, 1e3, [0.03, 0.2, 0.8, 0.1]),
    // Reeds, flutes, leads, pads.
    tone(2.0, 1.3, 1e3, [0.02, 0.2, 0.85, 0.08]),
    tone(1.0, 0.35, 1e3, [0.04, 0.2, 0.9, 0.1]),
    tone(1.0, 3.0, 1e3, [0.005, 0.2, 0.8, 0.08]),
    tone(1.0, 0.9, 1e3, [0.25, 0.5, 0.9, 0.6]),
    // Effects, plucked strings of the world, drums with a tone, noises.
    tone(1.41, 1.5, 2.0, [0.1, 1.0, 0.6, 0.5]),
    tone(1.0, 2.0, 0.2, [0.002, 0.8, 0.0, 0.1]),
    tone(1.41, 1.5, 0.1, [0.001, 0.4, 0.0, 0.1]),
    tone(7.1, 4.0, 1e3, [0.05, 0.5, 0.5, 0.3]),
];

/// A drum: how much of it is noise, the pitch in Hz, how fast the pitch falls, and how long it sounds.
#[derive(Clone, Copy)]
struct Drum {
    noise: f32,
    pitch: f32,
    fall: f32,
    length: f32,
}

fn drum(key: u8) -> Drum {
    let d = |noise, pitch, fall, length| Drum { noise, pitch, fall, length };
    match key {
        35 | 36 => d(0.05, 55.0, 0.05, 0.25),
        38 | 40 => d(0.7, 180.0, 0.08, 0.18),
        37 | 39 | 54 | 69 | 70 | 82 => d(0.9, 900.0, 1.0, 0.07),
        42 | 44 => d(1.0, 6000.0, 1.0, 0.05),
        46 => d(1.0, 6000.0, 1.0, 0.35),
        49 | 52 | 55 | 57 => d(1.0, 5000.0, 1.0, 1.1),
        51 | 53 | 59 => d(0.6, 4300.0, 1.0, 0.7),
        // The toms and all others get higher with their key.
        _ => d(0.1, 65.4 * 2f32.powf((f32::from(key) - 36.0) / 12.0), 0.2, 0.3),
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Tone(Tone),
    Drum(Drum),
}

struct Voice {
    channel: usize,
    key: u8,
    kind: Kind,
    /// How hard the key was hit, from 0 to 1.
    hard: f32,
    /// Seconds since the start, and since the end of the key.
    age: f32,
    ended: Option<f32>,
    /// The key is up, but the pedal is down.
    kept: bool,
    /// The places in the two waves, from 0 to 1.
    first: f32,
    second: f32,
    /// How loud it was at the end of the step before, on both sides.
    level: [f32; 2],
}

impl Voice {
    /// How loud the voice is now, without the volume of its channel.
    fn envelope(&self) -> f32 {
        match self.kind {
            Kind::Drum(d) => (1.0 - self.age / d.length).max(0.0).powi(2),
            Kind::Tone(t) => {
                let held = self.ended.map_or(self.age, |end| self.age - end);
                let rise = (held / t.attack).min(1.0);
                let after = (held - t.attack).max(0.0);
                let level = rise * (t.hold + (1.0 - t.hold) * (-3.0 * after / t.decay).exp());
                level * self.ended.map_or(1.0, |end| (1.0 - end / t.release).max(0.0))
            }
        }
    }

    fn is_over(&self) -> bool {
        self.age > 0.01 && self.envelope() < 0.001
    }
}

#[derive(Clone, Copy)]
struct Channel {
    program: u8,
    volume: f32,
    expression: f32,
    /// From 0 on the left to 1 on the right.
    place: f32,
    /// How many half tones higher.
    bend: f32,
    pedal: bool,
}

const FRESH: Channel =
    Channel { program: 0, volume: 0.79, expression: 1.0, place: 0.5, bend: 0.0, pedal: false };

pub struct Synth {
    rate: f32,
    channels: [Channel; 16],
    voices: Vec<Voice>,
    noise: u32,
}

/// A sine wave. `at` counts whole waves.
#[inline]
fn sine(at: f32) -> f32 {
    // A curve through the ends and the tops of the wave, which is near enough for overtones that nobody measures.
    let x = at - at.floor() - 0.5;
    let y = x * (8.0 - 16.0 * x.abs());
    -(0.775 * y + 0.225 * y * y.abs())
}

impl Synth {
    pub fn new(rate: u32) -> Synth {
        Synth { rate: rate as f32, channels: [FRESH; 16], voices: Vec::new(), noise: 0x1234_5678 }
    }

    pub fn take(&mut self, event: Event) {
        match event {
            Event::On(channel, key, hard) => self.start(usize::from(channel), key, hard),
            Event::Off(channel, key) => self.lift(usize::from(channel), key),
            Event::Program(channel, program) => self.channels[usize::from(channel)].program = program,
            Event::Bend(channel, bend) => {
                self.channels[usize::from(channel)].bend = f32::from(bend) / 8192.0 * 2.0;
            }
            Event::Control(channel, control, value) => self.control(usize::from(channel), control, value),
        }
    }

    fn start(&mut self, channel: usize, key: u8, hard: u8) {
        // The same key again ends the note before.
        self.lift(channel, key);
        if self.voices.len() >= VOICES {
            let quiet = (0..self.voices.len()).min_by(|a, b| {
                let level = |n: usize| self.voices[n].level.iter().sum::<f32>();
                level(*a).total_cmp(&level(*b))
            });
            quiet.map(|n| self.voices.swap_remove(n));
        }
        let kind = if channel == DRUMS {
            Kind::Drum(drum(key))
        } else {
            Kind::Tone(GROUPS[usize::from(self.channels[channel].program / 8) & 15])
        };
        self.voices.push(Voice {
            channel,
            key,
            kind,
            hard: (f32::from(hard) / 127.0).powi(2),
            age: 0.0,
            ended: None,
            kept: false,
            first: 0.0,
            second: 0.0,
            level: [0.0; 2],
        });
    }

    fn lift(&mut self, channel: usize, key: u8) {
        let pedal = self.channels[channel].pedal;
        for v in &mut self.voices {
            if v.channel == channel && v.key == key && v.ended.is_none() {
                (v.kept, v.ended) = (pedal, if pedal { None } else { Some(0.0) });
            }
        }
    }

    fn control(&mut self, channel: usize, control: u8, value: u8) {
        let part = f32::from(value) / 127.0;
        let c = &mut self.channels[channel];
        match control {
            7 => c.volume = part,
            10 => c.place = part,
            11 => c.expression = part,
            64 => {
                c.pedal = value >= 64;
                if value < 64 {
                    let kept = self.voices.iter_mut().filter(|v| v.channel == channel && v.kept);
                    kept.for_each(|v| (v.kept, v.ended) = (false, Some(0.0)));
                }
            }
            120 => self.voices.retain(|v| v.channel != channel),
            121 => (c.expression, c.bend, c.pedal) = (1.0, 0.0, false),
            123..=127 => {
                let held = self.voices.iter_mut().filter(|v| v.channel == channel && v.ended.is_none());
                held.for_each(|v| v.ended = Some(0.0));
            }
            _ => (),
        }
    }

    /// Ends all notes at once.
    pub fn silence(&mut self) {
        self.voices.clear();
    }

    /// The next frames, for the left and the right side.
    pub fn step(&mut self) -> [[f32; 2]; STEP] {
        let mut out = [[0.0; 2]; STEP];
        let long = STEP as f32 / self.rate;
        for v in &mut self.voices {
            let c = self.channels[v.channel];
            let loud = v.envelope() * v.hard * (c.volume * c.expression).powi(2) * LOUDNESS;
            // Both sides together are equally loud at every place.
            let angle = c.place * std::f32::consts::FRAC_PI_2;
            let want = [loud * angle.cos() * 1.41, loud * angle.sin() * 1.41];
            let rise = [(want[0] - v.level[0]) / STEP as f32, (want[1] - v.level[1]) / STEP as f32];
            let mut put = |out: &mut [f32; 2], sound: f32| {
                v.level[0] += rise[0];
                v.level[1] += rise[1];
                out[0] += sound * v.level[0];
                out[1] += sound * v.level[1];
            };
            match v.kind {
                Kind::Tone(t) => {
                    let pitch = 440.0 * 2f32.powf((f32::from(v.key) + c.bend - 69.0) / 12.0) / self.rate;
                    // High tones have no room for overtones.
                    let bright = t.bright * (-v.age / t.dull).exp() * (1.0 - pitch * 6.0).clamp(0.0, 1.0);
                    let deep = bright * (0.4 + 0.6 * v.hard) / TAU;
                    for o in &mut out {
                        put(o, sine(v.first + deep * sine(v.second)));
                        v.first += pitch;
                        v.second += pitch * t.ratio;
                    }
                }
                Kind::Drum(d) => {
                    let pitch = d.pitch * (1.0 + 2.0 * (-v.age / d.fall).exp()) / self.rate;
                    for o in &mut out {
                        self.noise ^= self.noise << 13;
                        self.noise ^= self.noise >> 17;
                        self.noise ^= self.noise << 5;
                        let noise = self.noise as i32 as f32 / i32::MAX as f32;
                        put(o, d.noise * noise + (1.0 - d.noise) * sine(v.first));
                        v.first += pitch;
                    }
                }
            }
            (v.first, v.second) = (v.first.fract(), v.second.fract());
            v.age += long;
            if let Some(end) = &mut v.ended {
                *end += long;
            }
        }
        self.voices.retain(|v| !v.is_over());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays for some seconds. Returns the power, and how often the wave goes up through zero.
    fn listen(s: &mut Synth, seconds: f32) -> (f32, u32) {
        let (mut power, mut waves, mut last, mut count) = (0.0, 0, 0.0, 0);
        for _ in 0..(seconds * 44_100.0) as usize / STEP {
            for [left, right] in s.step() {
                assert!(left.is_finite() && right.is_finite());
                power += left * left + right * right;
                waves += u32::from(last < 0.0 && left >= 0.0);
                last = left;
                count += 1;
            }
        }
        (power / count as f32, waves)
    }

    #[test]
    fn a_note_has_its_pitch_and_ends() {
        let mut s = Synth::new(44_100);
        // A flute, which has few overtones.
        s.take(Event::Program(0, 73));
        s.take(Event::On(0, 69, 100));
        let (power, waves) = listen(&mut s, 1.0);
        assert!(power > 1e-4 && waves.abs_diff(440) < 4, "{power} {waves}");
        s.take(Event::Bend(0, 8191));
        assert!(listen(&mut s, 1.0).1.abs_diff(494) < 4);
        s.take(Event::Off(0, 69));
        listen(&mut s, 0.5);
        assert!(s.voices.is_empty() && listen(&mut s, 0.1).0 == 0.0);
    }

    #[test]
    fn the_pedal_keeps_notes() {
        let mut s = Synth::new(44_100);
        s.take(Event::Program(0, 48));
        for e in [Event::Control(0, 64, 127), Event::On(0, 60, 90), Event::Off(0, 60)] {
            s.take(e);
        }
        assert!(listen(&mut s, 0.5).0 > 1e-5 && listen(&mut s, 0.5).0 > 1e-5);
        s.take(Event::Control(0, 64, 0));
        listen(&mut s, 0.5);
        assert!(s.voices.is_empty());
    }

    #[test]
    fn many_notes_stay_below_the_limit_of_voices() {
        let mut s = Synth::new(44_100);
        for key in 0..127 {
            s.take(Event::On(key % 16, key, 127));
            s.step();
        }
        assert_eq!(s.voices.len(), VOICES);
        s.take(Event::On(9, 38, 127));
        assert!(listen(&mut s, 2.0).0 > 0.0);
    }
}
