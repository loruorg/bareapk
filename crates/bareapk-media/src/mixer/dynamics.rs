//! Gains and compressors for parts of the spectrum, and a limiter for all of it.
//!
//! The sound is cut into parts that overlap by half. Each one becomes a spectrum, is changed there, and comes back. So the sound
//! is late by the length of one part.

use std::f32::consts::TAU;

use super::RATE;
use super::resample::Frame;

/// Frames of one part, and from one part to the next.
const PART: usize = 512;
const STEP: usize = PART / 2;
/// Different tones of a part.
const TONES: usize = PART / 2 + 1;
/// Levels below this are silence, in decibels.
const SILENCE: f32 = -120.0;

/// A gain for the tones up to a frequency, from the end of the band before.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Band {
    /// In Hz.
    pub until: f32,
    /// In decibels.
    pub gain: f32,
}

/// How levels are pressed together. Levels are in decibels, times in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub attack: f32,
    pub release: f32,
    pub ratio: f32,
    pub threshold: f32,
    /// How wide the bend at the threshold is.
    pub knee: f32,
    /// Below this level the sound gets quieter by the second ratio.
    pub gate: f32,
    pub expansion: f32,
    pub gain: f32,
}

/// A compressor for a band.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Press {
    pub until: f32,
    /// Before the level is measured.
    pub gain: f32,
    /// `None` when the band stays as it is.
    pub curve: Option<Curve>,
}

/// The settings for one side.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    /// In decibels.
    pub gain: f32,
    pub before: Vec<Band>,
    pub press: Vec<Press>,
    pub after: Vec<Band>,
    /// The limiter with the number of its group. Limiters of one group do the same.
    pub limit: Option<(i32, Curve)>,
}

fn factor(decibels: f32) -> f32 {
    10f32.powf(decibels / 20.0)
}

impl Curve {
    /// The change for a level, both in decibels.
    fn change(&self, level: f32) -> f32 {
        let (over, half) = (level - self.threshold, self.knee.max(0.0) / 2.0);
        let less = 1.0 / self.ratio.max(1.0) - 1.0;
        if over > half {
            less * over
        } else if over > -half {
            less * (over + half).powi(2) / (4.0 * half)
        } else if level < self.gate {
            (self.expansion.max(1.0) - 1.0) * (level - self.gate)
        } else {
            0.0
        }
    }

    /// Follows the level of a part and gives the factor for it.
    fn follow(&self, power: f32, kept: &mut f32) -> f32 {
        let level = power.sqrt();
        let millis = if level > *kept { self.attack } else { self.release };
        let parts = millis.max(0.0) / 1000.0 * RATE as f32 / STEP as f32;
        let stays = if parts > 0.0 { (-1.0 / parts).exp() } else { 0.0 };
        *kept = level + (*kept - level) * stays;
        let level = (20.0 * kept.max(1e-9).log10()).max(SILENCE);
        factor(self.change(level) + self.gain)
    }
}

/// Factors for all tones from bands.
fn factors(bands: &[Band]) -> [f32; TONES] {
    let mut out = [1.0; TONES];
    let mut start = 0;
    for band in bands {
        let end = tone(band.until);
        out[start.min(end)..end].fill(factor(band.gain));
        start = end;
    }
    out
}

/// The first tone above a frequency.
fn tone(at: f32) -> usize {
    ((at * PART as f32 / RATE as f32 + 0.5).max(0.0) as usize).min(TONES)
}

type Number = [f32; 2];

fn times(a: Number, b: Number) -> Number {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

/// A side as it is ready for work.
struct Work {
    /// Until the compressors, and after them.
    before: [f32; TONES],
    after: [f32; TONES],
    /// The tones of each compressor, and the level that it follows.
    press: Vec<(std::ops::Range<usize>, Curve, f32)>,
    limit: Option<(i32, Curve, f32)>,
}

impl Work {
    fn new(side: &Side) -> Work {
        let mut before = factors(&side.before);
        let mut press = Vec::new();
        let mut start = 0;
        for p in &side.press {
            let end = tone(p.until);
            if let Some(curve) = p.curve {
                before[start.min(end)..end].iter_mut().for_each(|f| *f *= factor(p.gain));
                press.push((start.min(end)..end, curve, 0.0));
            }
            start = end;
        }
        let gain = factor(side.gain);
        before.iter_mut().for_each(|f| *f *= gain);
        let limit = side.limit.map(|(group, curve)| (group, curve, 0.0));
        Work { before, after: factors(&side.after), press, limit }
    }

    /// Changes a spectrum, except for the limiter, and gives the power that is left.
    fn run(&mut self, tones: &mut [Number; TONES]) -> f32 {
        tones.iter_mut().zip(&self.before).for_each(|(t, f)| *t = t.map(|v| v * f));
        for (range, curve, kept) in &mut self.press {
            let power = power(tones, range.clone());
            let by = curve.follow(power, kept);
            tones[range.clone()].iter_mut().for_each(|t| *t = t.map(|v| v * by));
        }
        tones.iter_mut().zip(&self.after).for_each(|(t, f)| *t = t.map(|v| v * f));
        power(tones, 0..TONES)
    }
}

/// The mean square of the sound that some tones make.
fn power(tones: &[Number; TONES], range: std::ops::Range<usize>) -> f32 {
    // All but the first and the last one stand for two. The window takes half of the power away.
    let twice = |n: usize| if n == 0 || n == TONES - 1 { 1.0 } else { 2.0 };
    let sum: f32 = range.map(|n| (tones[n][0].powi(2) + tones[n][1].powi(2)) * twice(n)).sum();
    sum * 2.0 / (PART * PART) as f32
}

pub(super) struct Dynamics {
    settings: [Side; 2],
    sides: [Work; 2],
    window: [f32; PART],
    turns: [Number; PART / 2],
    /// The last part, whose second half is new.
    heard: [Frame; PART],
    /// What the parts until now give together.
    sum: [Frame; PART],
    /// Frames of the present step.
    at: usize,
}

impl Dynamics {
    pub fn new(settings: &[Side; 2]) -> Dynamics {
        let part = |n: usize| TAU * n as f32 / PART as f32;
        Dynamics {
            settings: settings.clone(),
            sides: std::array::from_fn(|n| Work::new(&settings[n])),
            // Twice this window, and its halves one over the other, give one everywhere.
            window: std::array::from_fn(|n| (part(n) / 2.0).sin()),
            turns: std::array::from_fn(|n| [part(n).cos(), -part(n).sin()]),
            heard: [[0.0; 2]; PART],
            sum: [[0.0; 2]; PART],
            at: 0,
        }
    }

    pub fn settings(&self) -> &[Side; 2] {
        &self.settings
    }

    pub fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            self.heard[STEP + self.at] = *frame;
            *frame = self.sum[self.at];
            self.at += 1;
            if self.at == STEP {
                self.at = 0;
                self.part();
            }
        }
    }

    fn part(&mut self) {
        // Both sides go together: one is the real part, and the other one the imaginary part.
        let mut all: [Number; PART] = std::array::from_fn(|n| self.heard[n].map(|v| v * self.window[n]));
        self.transform(&mut all);
        let mut tones = [[[0.0; 2]; TONES]; 2];
        for n in 0..TONES {
            let (a, b) = (all[n], all[(PART - n) % PART]);
            tones[0][n] = [(a[0] + b[0]) / 2.0, (a[1] - b[1]) / 2.0];
            tones[1][n] = [(a[1] + b[1]) / 2.0, (b[0] - a[0]) / 2.0];
        }
        let powers: [f32; 2] = std::array::from_fn(|n| self.sides[n].run(&mut tones[n]));
        let mut limits = [1.0; 2];
        for (n, side) in self.sides.iter_mut().enumerate() {
            if let Some((_, curve, kept)) = &mut side.limit {
                limits[n] = curve.follow(powers[n], kept);
            }
        }
        if let [Some((a, ..)), Some((b, ..))] = self.sides.each_ref().map(|s| s.limit.as_ref())
            && a == b
        {
            limits = [limits[0].min(limits[1]); 2];
        }
        for n in 0..TONES {
            let [l, r] = [tones[0][n].map(|v| v * limits[0]), tones[1][n].map(|v| v * limits[1])];
            all[n] = [l[0] - r[1], l[1] + r[0]];
            all[(PART - n) % PART] = [l[0] + r[1], r[0] - l[1]];
        }
        // The way back is the same with the two parts of each number exchanged.
        all.iter_mut().for_each(|v| v.reverse());
        self.transform(&mut all);
        self.sum.copy_within(STEP.., 0);
        self.sum[STEP..].fill([0.0; 2]);
        for (n, (sum, v)) in self.sum.iter_mut().zip(&all).enumerate() {
            let by = self.window[n] / PART as f32;
            *sum = [sum[0] + v[1] * by, sum[1] + v[0] * by];
        }
        self.heard.copy_within(STEP.., 0);
    }

    /// The Fourier transform.
    fn transform(&self, all: &mut [Number; PART]) {
        let bits = PART.trailing_zeros();
        for n in 0..PART {
            let other = n.reverse_bits() >> (usize::BITS - bits);
            if n < other {
                all.swap(n, other);
            }
        }
        let mut half = 1;
        while half < PART {
            let step = PART / 2 / half;
            for block in all.chunks_exact_mut(2 * half) {
                let (first, second) = block.split_at_mut(half);
                for (n, (a, b)) in first.iter_mut().zip(second).enumerate() {
                    let v = times(*b, self.turns[n * step]);
                    (*a, *b) = ([a[0] + v[0], a[1] + v[1]], [a[0] - v[0], a[1] - v[1]]);
                }
            }
            half *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Curve = Curve {
        attack: 1.0,
        release: 60.0,
        ratio: 10.0,
        threshold: -20.0,
        knee: 0.0,
        gate: -200.0,
        expansion: 1.0,
        gain: 0.0,
    };

    fn sine(level: f32, at: f32, n: usize) -> f32 {
        // A sine wave is 3 decibels quieter than its highest point.
        factor(level + 3.0103) * (TAU * at * n as f32 / RATE as f32).sin()
    }

    /// The levels of both sides after a second of tones on each.
    fn levels(side: &Side, tones: [(f32, f32); 2]) -> [f32; 2] {
        let mut d = Dynamics::new(&[side.clone(), side.clone()]);
        let mut frames: Vec<Frame> =
            (0..48_000).map(|n| tones.map(|(level, at)| sine(level, at, n))).collect();
        frames.chunks_mut(480).for_each(|part| d.run(part));
        std::array::from_fn(|side| {
            let end = &frames[38_400..];
            10.0 * (end.iter().map(|f| f[side].powi(2)).sum::<f32>() / end.len() as f32).log10()
        })
    }

    #[track_caller]
    fn near(found: [f32; 2], wanted: [f32; 2]) {
        assert!(found.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.3), "{found:?} {wanted:?}");
    }

    #[test]
    fn nothing_to_do_changes_nothing() {
        let mut d = Dynamics::new(&Default::default());
        let old: Vec<Frame> = (0..4000).map(|n| [sine(-9.0, 700.0, n), sine(-9.0, 90.0, n)]).collect();
        let mut new = old.clone();
        new.chunks_mut(300).for_each(|part| d.run(part));
        for (n, frame) in new.iter().enumerate().skip(PART) {
            let was = old[n - PART];
            assert!((0..2).all(|s| (frame[s] - was[s]).abs() < 1e-4), "{n}: {frame:?} {was:?}");
        }
    }

    #[test]
    fn a_band_has_its_own_gain() {
        let bands = vec![Band { until: 500.0, gain: 0.0 }, Band { until: 4000.0, gain: -12.0 }];
        let side = Side { gain: 2.0, after: bands, ..Side::default() };
        near(levels(&side, [(-20.0, 200.0), (-20.0, 1500.0)]), [-18.0, -30.0]);
        near(levels(&side, [(-20.0, 9000.0), (-90.0, 9000.0)]), [-18.0, -88.0]);
    }

    #[test]
    fn loud_bands_are_pressed() {
        let curve = Some(Curve { ratio: 4.0, gain: 3.0, ..LIMIT });
        let press = vec![
            Press { until: 1000.0, gain: 0.0, curve },
            Press { until: 20_000.0, gain: 9.0, curve: None },
        ];
        let side = Side { press, ..Side::default() };
        // Sixteen decibels over the threshold become four.
        near(levels(&side, [(-4.0, 300.0), (-4.0, 5000.0)]), [-13.0, -4.0]);
        near(levels(&side, [(-30.0, 300.0), (-30.0, 5000.0)]), [-27.0, -30.0]);
    }

    #[test]
    fn a_limiter_keeps_both_sides_together() {
        let side = |curve| Side { limit: Some((0, curve)), ..Side::default() };
        near(levels(&side(LIMIT), [(-10.0, 400.0), (-40.0, 400.0)]), [-19.0, -49.0]);
        let gate = Curve { gate: -50.0, expansion: 2.0, ..LIMIT };
        near(levels(&side(gate), [(-60.0, 400.0), (-60.0, 400.0)]), [-70.0, -70.0]);
    }

    #[test]
    fn a_curve_bends_at_the_threshold() {
        let curve = Curve { knee: 10.0, ratio: 2.0, ..LIMIT };
        let wanted = [(-30.0, 0.0), (-25.0, 0.0), (-20.0, -0.625), (-15.0, -2.5), (0.0, -10.0)];
        for (level, change) in wanted {
            assert!((curve.change(level) - change).abs() < 1e-3, "{level}: {}", curve.change(level));
        }
    }
}
