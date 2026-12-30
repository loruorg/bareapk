//! Makes speech and music faster or slower without another pitch: whole waves are left out or repeated, with a soft change
//! from one to the next.

use std::collections::VecDeque;

use super::resample::Frame;

/// The longest and the shortest wave that is looked for, in frames of a second.
const LOWEST: u32 = 65;
const HIGHEST: u32 = 400;
/// The search looks at about this many samples in a second first.
const COARSE: u32 = 4000;

pub struct Stretch {
    longest: usize,
    shortest: usize,
    skip: usize,
    input: VecDeque<Frame>,
    output: VecDeque<Frame>,
    /// Frames that go to the output as they are.
    copy: usize,
}

impl Stretch {
    pub fn new(rate: u32) -> Stretch {
        Stretch {
            longest: (rate / LOWEST).max(4) as usize,
            shortest: (rate / HIGHEST).max(2) as usize,
            skip: (rate / COARSE).max(1) as usize,
            input: VecDeque::new(),
            output: VecDeque::new(),
            copy: 0,
        }
    }

    pub fn clear(&mut self) {
        self.input.clear();
        self.output.clear();
        self.copy = 0;
    }

    /// The next frame of the sound at `speed`. `next` gives the frames of the original.
    pub fn next(&mut self, speed: f64, mut next: impl FnMut() -> Option<Frame>) -> Option<Frame> {
        loop {
            if let Some(f) = self.output.pop_front() {
                return Some(f);
            }
            if self.copy > 0 {
                let f = self.input.pop_front().or_else(&mut next);
                self.copy = if f.is_some() { self.copy - 1 } else { 0 };
                return f;
            }
            while self.input.len() < 2 * self.longest {
                match next() {
                    Some(f) => self.input.push_back(f),
                    // The last frames are too few for a wave.
                    None => return self.input.pop_front(),
                }
            }
            if (speed - 1.0).abs() < 1e-3 {
                self.copy = self.input.len();
            } else {
                self.step(speed);
            }
        }
    }

    fn step(&mut self, speed: f64) {
        let all: &[Frame] = self.input.make_contiguous();
        let wave = find_wave(all, self.shortest, self.longest, self.skip);
        let length = wave as f64;
        if speed > 1.0 {
            // One wave goes into the next one, and the rest is copied until the average is right.
            let (blend, copy) = if speed >= 2.0 {
                (length / (speed - 1.0), 0.0)
            } else {
                (length, length * (2.0 - speed) / (speed - 1.0))
            };
            let blend = (blend as usize).max(1);
            self.output.extend(fade(&all[..blend], &all[wave..wave + blend]));
            self.input.drain(..wave + blend);
            self.copy = copy as usize;
        } else {
            // One wave comes twice.
            let (blend, copy) = if speed < 0.5 {
                (length * speed / (1.0 - speed), 0.0)
            } else {
                (length, length * (2.0 * speed - 1.0) / (1.0 - speed))
            };
            let blend = (blend as usize).max(1);
            self.output.extend(&all[..wave]);
            self.output.extend(fade(&all[wave..wave + blend], &all[..blend]));
            self.input.drain(..blend);
            self.copy = copy as usize;
        }
    }
}

fn fade<'a>(from: &'a [Frame], to: &'a [Frame]) -> impl Iterator<Item = Frame> + 'a {
    let part = 1.0 / from.len() as f32;
    from.iter().zip(to).enumerate().map(move |(n, (a, b))| {
        let k = n as f32 * part;
        [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]
    })
}

/// The length after which the sound is most like itself.
fn find_wave(all: &[Frame], shortest: usize, longest: usize, skip: usize) -> usize {
    let one = |f: &Frame| f[0] + f[1];
    let search = |from: usize, to: usize, skip: usize, step: usize| {
        let mut best = (f32::MAX, from);
        for length in (from..=to).step_by(step) {
            let mut difference = 0.0;
            for i in (0..length).step_by(skip) {
                difference += (one(&all[i]) - one(&all[i + length])).abs();
            }
            let mean = difference / (length as f32 / skip as f32);
            if mean < best.0 {
                best = (mean, length);
            }
        }
        best.1
    };
    let rough = search(shortest, longest, skip, skip);
    if skip == 1 {
        return rough;
    }
    search(rough.saturating_sub(skip).max(shortest), (rough + skip).min(longest), 1, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 44_100.0;

    /// Length and crossings of zero of a tone at another speed.
    fn change(speed: f64) -> (f64, f64) {
        let mut n = 0;
        let mut s = Stretch::new(RATE as u32);
        let mut out = Vec::new();
        while let Some(f) = s.next(speed, || {
            n += 1;
            (n <= 44_100).then(|| [(std::f64::consts::TAU * 220.0 * n as f64 / RATE).sin() as f32; 2])
        }) {
            out.push(f[0]);
        }
        let crossings = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        (out.len() as f64 / RATE, crossings as f64 / (out.len() as f64 / RATE))
    }

    #[test]
    fn the_length_changes_and_the_pitch_stays() {
        for speed in [0.25, 0.5, 0.75, 0.9, 1.0, 1.25, 1.5, 2.0, 3.0] {
            let (length, pitch) = change(speed);
            // The last two waves are not changed.
            let most = 0.035 * (1.0 / speed).max(1.0);
            assert!((length - 1.0 / speed).abs() < most, "speed {speed}: {length} s");
            assert!((pitch - 220.0).abs() < 4.0, "speed {speed}: {pitch} Hz");
        }
    }
}
