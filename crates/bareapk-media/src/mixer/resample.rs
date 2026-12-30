//! Changes the rate of a sound with a filter: each new frame is a weighted sum of the old ones around it.

use std::sync::{Arc, OnceLock};

/// Old frames for one new frame.
pub const TAPS: usize = 16;
/// Places between two old frames that have their own weights. Others are between two of these.
const PHASES: usize = 128;

pub type Frame = [f32; 2];

struct Table(Box<[[f32; TAPS]; PHASES + 1]>);

impl Table {
    /// `cutoff` is 1 when nothing is taken away, and less when the new rate is lower than the old one.
    fn new(cutoff: f64) -> Table {
        let mut rows = Box::new([[0.0; TAPS]; PHASES + 1]);
        for (n, row) in rows.iter_mut().enumerate() {
            let shift = n as f64 / PHASES as f64;
            let mut weights = [0.0f64; TAPS];
            for (k, w) in weights.iter_mut().enumerate() {
                // Distance from the new frame, which lies between the two in the middle.
                let x = k as f64 - (TAPS / 2 - 1) as f64 - shift;
                let angle = std::f64::consts::PI * x * cutoff;
                let wave = if x == 0.0 { 1.0 } else { angle.sin() / angle };
                let edge = x / (TAPS / 2) as f64;
                let window = if edge.abs() >= 1.0 { 0.0 } else { bessel(8.0 * (1.0 - edge * edge).sqrt()) };
                *w = wave * window;
            }
            let sum: f64 = weights.iter().sum();
            for (to, w) in row.iter_mut().zip(weights) {
                *to = (w / sum) as f32;
            }
        }
        Table(rows)
    }
}

/// The function in the window that keeps the sides of the filter low.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for n in 1..20 {
        term *= (x / (2.0 * n as f64)).powi(2);
        sum += term;
    }
    sum
}

fn table_for(step: f64) -> Arc<Table> {
    // Most sounds get more frames, and they share one table.
    static FULL: OnceLock<Arc<Table>> = OnceLock::new();
    if step <= 1.0 {
        FULL.get_or_init(|| Arc::new(Table::new(1.0))).clone()
    } else {
        Arc::new(Table::new((1.0 / step).max(0.05)))
    }
}

/// The last frames of a sound, and where the next new one lies.
pub struct Resampler {
    table: Option<(f64, Arc<Table>)>,
    /// Twice the same ring, so that a window never wraps.
    window: [Frame; 2 * TAPS],
    at: usize,
    /// Place between the two frames in the middle, from 0 to 1.
    place: f64,
    /// The window has frames of this sound.
    filled: bool,
}

impl Default for Resampler {
    fn default() -> Self {
        Resampler { table: None, window: [[0.0; 2]; 2 * TAPS], at: 0, place: 0.0, filled: false }
    }
}

impl Resampler {
    /// Forgets the sound, before another one.
    pub fn clear(&mut self) {
        self.window = [[0.0; 2]; 2 * TAPS];
        (self.at, self.place, self.filled) = (0, 0.0, false);
    }

    fn push(&mut self, f: Frame) {
        self.window[self.at] = f;
        self.window[self.at + TAPS] = f;
        self.at = (self.at + 1) % TAPS;
    }

    /// Fills `out` with frames that lie `step` old frames apart. `next` gives the old ones, `None` when there are no more.
    /// Returns how many new frames were made.
    pub fn run(&mut self, step: f64, out: &mut [Frame], mut next: impl FnMut() -> Option<Frame>) -> usize {
        if step == 1.0 && !self.filled {
            // The same rate from the start: nothing to compute.
            for (n, o) in out.iter_mut().enumerate() {
                let Some(f) = next() else { return n };
                *o = f;
            }
            return out.len();
        }
        if self.table.as_ref().is_none_or(|(s, _)| *s != step) {
            self.table = Some((step, table_for(step)));
        }
        let Some(table) = self.table.as_ref().map(|t| t.1.clone()) else { return 0 };
        if !self.filled {
            // The filter looks ahead by half of its length.
            for _ in 0..=TAPS / 2 {
                let Some(f) = next() else { return 0 };
                self.push(f);
            }
            self.filled = true;
        }
        for (n, o) in out.iter_mut().enumerate() {
            while self.place >= 1.0 {
                let Some(f) = next() else { return n };
                self.push(f);
                self.place -= 1.0;
            }
            let row = self.place * PHASES as f64;
            let (low, part) = (row as usize, row.fract() as f32);
            let (a, b) = (&table.0[low], &table.0[low + 1]);
            let window = &self.window[self.at..self.at + TAPS];
            let mut sum = [0.0f32; 2];
            for ((f, a), b) in window.iter().zip(a).zip(b) {
                let w = a + (b - a) * part;
                sum[0] += f[0] * w;
                sum[1] += f[1] * w;
            }
            *o = sum;
            self.place += step;
        }
        out.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone through the filter, and how far the result is from the same tone at the new rate, in decibels.
    fn error(from: f64, to: f64, tone: f64) -> f64 {
        let old = |n: usize| (std::f64::consts::TAU * tone * n as f64 / from).sin() as f32;
        let mut r = Resampler::default();
        let mut n = 0;
        let mut out = vec![[0.0; 2]; 4000];
        let made = r.run(from / to, &mut out, || {
            n += 1;
            Some([old(n - 1), 0.0])
        });
        assert_eq!(made, 4000);
        let sum: f64 = (100..3900)
            .map(|k| {
                let t = k as f64 / to;
                (out[k][0] as f64 - (std::f64::consts::TAU * tone * t).sin()).powi(2)
            })
            .sum();
        10.0 * (sum / 3800.0 / 0.5).log10()
    }

    #[test]
    fn tones_stay_clean() {
        for (from, to, tone, least) in [
            (44_100.0, 48_000.0, 1000.0, -75.0),
            (22_050.0, 48_000.0, 1000.0, -75.0),
            (8000.0, 48_000.0, 700.0, -75.0),
            (96_000.0, 48_000.0, 1000.0, -60.0),
            (44_100.0, 48_000.0, 10_000.0, -60.0),
        ] {
            let e = error(from, to, tone);
            assert!(e < least, "{from} to {to} at {tone}: {e:.1} dB");
        }
    }

    #[test]
    fn the_same_rate_changes_nothing() {
        let mut n = 0.0;
        let mut out = [[0.0; 2]; 10];
        let made = Resampler::default().run(1.0, &mut out, || {
            n += 1.0;
            (n < 8.0).then_some([n, -n])
        });
        assert_eq!((made, out[6]), (7, [7.0, -7.0]));
    }
}
