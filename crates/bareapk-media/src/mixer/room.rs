//! The sound of a room. Each of eight delays gives its echo to all of them, and loses a part of it, high tones first.

use super::RATE;
use super::resample::Frame;

/// What a room is like. Levels are factors, and times are seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    /// Until the echoes are 60 dB quieter.
    pub time: f32,
    /// The same for high tones, as a part of that time.
    pub high: f32,
    /// The level of the first echoes, and when they come.
    pub near: f32,
    pub near_after: f32,
    /// The level of the echoes that follow, and how long after the first ones they begin.
    pub far: f32,
    pub far_after: f32,
    /// From 0 for a small room to 1 for a large one.
    pub size: f32,
}

const LINES: usize = 8;
/// Lengths of the delays in a large room, in seconds. None is a multiple of another one.
const LENGTHS: [f32; LINES] = [0.0297, 0.0371, 0.0411, 0.0437, 0.0533, 0.0599, 0.0677, 0.0731];
/// The first echoes: the time after the first one, and the levels on the left and on the right.
const FIRST: [(f32, [f32; 2]); 6] = [
    (0.0, [0.8, 0.2]),
    (0.0053, [0.1, 0.7]),
    (0.0071, [0.6, 0.1]),
    (0.0113, [0.2, 0.5]),
    (0.0137, [0.4, 0.2]),
    (0.0179, [0.1, 0.4]),
];
/// Shorter echoes than these sound like metal.
const SHORTEST: f32 = 0.35;
/// Numbers near zero take a processor much more time than others.
const TINY: f32 = 1e-18;

fn frames(seconds: f32) -> usize {
    (seconds.max(0.0) * RATE as f32) as usize
}

/// Sound that comes back later.
struct Delay {
    kept: Vec<f32>,
    at: usize,
}

impl Delay {
    fn new(length: usize) -> Delay {
        Delay { kept: vec![0.0; length.max(1)], at: 0 }
    }

    /// The oldest one.
    fn last(&self) -> f32 {
        self.kept[self.at]
    }

    fn push(&mut self, v: f32) {
        self.kept[self.at] = v;
        self.at = if self.at + 1 == self.kept.len() { 0 } else { self.at + 1 };
    }

    /// The one that was pushed `n` before the newest one.
    fn back(&self, n: usize) -> f32 {
        let len = self.kept.len();
        self.kept[(self.at + len - 1 - n) % len]
    }
}

struct Line {
    delay: Delay,
    /// What is left of an echo, and how much high tones lose of that.
    gain: f32,
    damp: f32,
    last: f32,
}

impl Line {
    fn new(length: f32, room: &Room) -> Line {
        let left = |time: f32| 10f32.powf(-3.0 * length / time.max(0.05));
        let gain = left(room.time);
        let high = left(room.time * room.high) / gain;
        Line { delay: Delay::new(frames(length)), gain, damp: (1.0 - high) / (1.0 + high), last: 0.0 }
    }

    fn next(&mut self) -> f32 {
        let v = self.delay.last() * self.gain;
        self.last = v + (self.last - v) * self.damp;
        self.last
    }
}

/// The echoes in one room.
pub(super) struct Echoes {
    room: Room,
    before: Delay,
    /// Make one echo into many.
    spread: [Delay; 2],
    lines: [Line; LINES],
    level: f32,
}

impl Echoes {
    pub fn new(room: Room) -> Echoes {
        let size = SHORTEST + (1.0 - SHORTEST) * room.size.clamp(0.0, 1.0);
        let lines = LENGTHS.map(|l| Line::new(l * size, &room));
        // The longer the echoes last, the more of them are there at once.
        let middle = LENGTHS.iter().sum::<f32>() * size / LINES as f32;
        let level = room.far / (1.0 + room.time / (13.8 * middle)).sqrt();
        let longest = frames(room.near_after + room.far_after.max(FIRST[FIRST.len() - 1].0)) + 1;
        Echoes { room, before: Delay::new(longest), spread: [Delay::new(142), Delay::new(379)], lines, level }
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    /// Adds the echoes to the sound, or puts them in its place.
    pub fn run(&mut self, block: &mut [Frame], only: bool) {
        let first = FIRST.map(|(after, sides)| {
            (frames(self.room.near_after + after), sides.map(|side| side * self.room.near))
        });
        let far = frames(self.room.near_after + self.room.far_after);
        for frame in block {
            self.before.push((frame[0] + frame[1]) / 2.0 + TINY);
            let mut out = if only { [0.0; 2] } else { *frame };
            for (at, sides) in first {
                let v = self.before.back(at);
                out[0] += v * sides[0];
                out[1] += v * sides[1];
            }
            let mut v = self.before.back(far);
            for delay in &mut self.spread {
                let old = delay.last();
                let new = v + 0.6 * old;
                delay.push(new);
                v = old - 0.6 * new;
            }
            let mut echoes = [0.0; LINES];
            for (echo, line) in echoes.iter_mut().zip(&mut self.lines) {
                *echo = line.next();
            }
            // No energy gets lost on the way from each delay to all others.
            let shared = echoes.iter().sum::<f32>() * 2.0 / LINES as f32;
            for (echo, line) in echoes.iter().zip(&mut self.lines) {
                line.delay.push(v + echo - shared);
            }
            for (n, pair) in echoes.as_chunks::<4>().0.iter().enumerate() {
                let sign = if n == 0 { 1.0 } else { -1.0 };
                out[0] += (pair[0] + sign * pair[2]) * self.level;
                out[1] += (pair[1] + sign * pair[3]) * self.level;
            }
            *frame = out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALL: Room =
        Room { time: 1.5, high: 0.6, near: 0.5, near_after: 0.02, far: 1.0, far_after: 0.03, size: 1.0 };

    /// The answer of a room to one loud frame.
    fn answer(room: Room, seconds: f32) -> Vec<Frame> {
        let mut all = vec![[0.0; 2]; frames(seconds)];
        all[0] = [1.0; 2];
        let mut echoes = Echoes::new(room);
        all.chunks_mut(256).for_each(|part| echoes.run(part, true));
        all
    }

    fn power(all: &[Frame], from: f32, to: f32) -> f32 {
        let part = &all[frames(from)..frames(to)];
        10.0 * (part.iter().flatten().map(|v| v * v).sum::<f32>() / part.len() as f32).log10()
    }

    #[test]
    fn echoes_come_later_and_get_quieter() {
        let all = answer(HALL, 2.0);
        let first = all.iter().position(|f| f[0].abs() > 1e-6).unwrap();
        assert_eq!(first, frames(0.02));
        // 60 dB in 1.5 s are 20 dB in half a second. High tones make it a little faster.
        let lost = power(&all, 0.4, 0.6) - power(&all, 0.9, 1.1);
        assert!((18.0..32.0).contains(&lost), "{lost}");
        // Both sides hear it, and not the same.
        let sides = [0, 1].map(|n| all.iter().map(|f| f[n] * f[n]).sum::<f32>());
        assert!((0.3..3.0).contains(&(sides[0] / sides[1])), "{sides:?}");
        assert!(all.iter().any(|f| (f[0] - f[1]).abs() > 1e-3));
    }

    #[test]
    fn no_room_gets_louder_by_itself() {
        for (time, high) in [(0.1, 0.1), (7.0, 2.0), (20.0, 1.0)] {
            let room = Room { time, high, size: 0.0, far_after: 0.0, near_after: 0.0, ..HALL };
            let all = answer(room, 3.0);
            assert!(all.iter().flatten().all(|v| v.abs() < 1.5));
            assert!(power(&all, 2.5, 3.0) <= power(&all, 0.5, 1.0), "{time} {high}");
        }
    }
}
