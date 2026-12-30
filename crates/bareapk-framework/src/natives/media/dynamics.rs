//! The parameters of a `DynamicsProcessing`, as Java code sets them: words with 32 bits, by numbers that name them.

use std::collections::BTreeMap;

use bareapk_media::mixer::{Band, Press, Side, Slope};

const CHANNELS: i32 = 0x10;
const INPUT: i32 = 0x20;
const PLAN: i32 = 0x30;
const BEFORE: i32 = 0x40;
const PRESS: i32 = 0x50;
const AFTER: i32 = 0x60;
const LIMIT: i32 = 0x70;
/// A stage plus this is one of its bands.
const BAND: i32 = 5;

/// How many numbers name a parameter: itself, the side and the band. Then the words of its value.
const FORMS: [(i32, usize, usize); 9] = [
    (INPUT, 2, 1),
    (PLAN, 1, 9),
    (BEFORE, 2, 3),
    (BEFORE + BAND, 3, 3),
    (PRESS, 2, 3),
    (PRESS + BAND, 3, 11),
    (AFTER, 2, 3),
    (AFTER + BAND, 3, 3),
    (LIMIT, 2, 8),
];
const SIDES: i32 = 2;
/// As many bands as the platform allows.
const MOST_BANDS: i32 = 128;

/// The words of a parameter that nobody has set are zero.
#[derive(Default)]
pub(super) struct Parameters(BTreeMap<Vec<i32>, Vec<u32>>);

/// The number of words in the value. `None` for a name that does not exist.
fn words(name: &[i32]) -> Option<usize> {
    let (_, names, words) = FORMS.iter().find(|f| Some(&f.0) == name.first())?;
    let is_side = name.get(1).is_none_or(|side| (0..SIDES).contains(side));
    let is_band = name.get(2).is_none_or(|band| (0..MOST_BANDS).contains(band));
    (name.len() == *names && is_side && is_band).then_some(*words)
}

impl Parameters {
    fn read(&self, name: &[i32]) -> Vec<u32> {
        self.0.get(name).cloned().unwrap_or_else(|| vec![0; words(name).unwrap_or(0)])
    }

    pub fn get(&self, name: &[i32]) -> Option<Vec<u8>> {
        if name == [CHANNELS] {
            return Some(SIDES.to_ne_bytes().to_vec());
        }
        words(name)?;
        Some(self.read(name).iter().flat_map(|w| w.to_ne_bytes()).collect())
    }

    /// False when the name or the size of the value is wrong.
    pub fn set(&mut self, name: &[i32], value: &[u8]) -> bool {
        let (value, rest) = value.as_chunks();
        if words(name) != Some(value.len()) || !rest.is_empty() {
            return false;
        }
        self.0.insert(name.to_vec(), value.iter().map(|w| u32::from_ne_bytes(*w)).collect());
        true
    }

    /// What the mixer has to do for both sides.
    pub fn sides(&self) -> [Side; 2] {
        [0, 1].map(|side| self.side(side))
    }

    /// The bands of a stage, when it is on. `place` is where the plan says that it is there.
    fn bands(&self, stage: i32, place: usize, side: i32) -> Vec<Vec<u32>> {
        let (plan, own) = (self.read(&[PLAN]), self.read(&[stage, side]));
        if plan[place] == 0 || own[0] == 0 || own[1] == 0 {
            return Vec::new();
        }
        let count = (own[2] as i32).clamp(0, MOST_BANDS);
        (0..count).map(|band| self.read(&[stage + BAND, side, band])).collect()
    }

    fn side(&self, side: i32) -> Side {
        let float = f32::from_bits;
        let gains = |all: Vec<Vec<u32>>| {
            let band =
                |w: Vec<u32>| Band { until: float(w[1]), gain: if w[0] == 0 { 0.0 } else { float(w[2]) } };
            all.into_iter().map(band).collect()
        };
        let press = |w: Vec<u32>| {
            let [attack, release, ratio, threshold, knee, gate, expansion, before, gain] =
                std::array::from_fn(|n| float(w[n + 2]));
            let curve = Slope { attack, release, ratio, threshold, knee, gate, expansion, gain };
            Press { until: float(w[1]), gain: before, curve: (w[0] != 0).then_some(curve) }
        };
        let limit = self.read(&[LIMIT, side]);
        let has_limit = self.read(&[PLAN])[8] != 0 && limit[0] != 0 && limit[1] != 0;
        let [attack, release, ratio, threshold, gain] = std::array::from_fn(|n| float(limit[n + 3]));
        let curve = Slope {
            attack,
            release,
            ratio,
            threshold,
            gain,
            knee: 0.0,
            gate: f32::NEG_INFINITY,
            expansion: 1.0,
        };
        Side {
            gain: float(self.read(&[INPUT, side])[0]),
            before: gains(self.bands(BEFORE, 2, side)),
            press: self.bands(PRESS, 4, side).into_iter().map(press).collect(),
            after: gains(self.bands(AFTER, 6, side)),
            limit: has_limit.then_some((limit[2] as i32, curve)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(all: &[f32]) -> Vec<u8> {
        all.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    fn numbers(all: &[i32]) -> Vec<u8> {
        all.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn values_come_back() {
        let mut p = Parameters::default();
        assert_eq!(p.get(&[CHANNELS]), Some(numbers(&[2])));
        assert_eq!(p.get(&[LIMIT, 1]), Some(vec![0; 32]));
        assert!(p.set(&[INPUT, 1], &bytes(&[-3.0])));
        assert_eq!(p.get(&[INPUT, 1]), Some(bytes(&[-3.0])));
        let wrong: [(&[i32], usize); 5] =
            [(&[INPUT, 2], 4), (&[INPUT, 0], 8), (&[INPUT], 4), (&[1, 0], 4), (&[INPUT, 0], 3)];
        assert!(wrong.iter().all(|(name, size)| !p.set(name, &vec![0; *size])));
        assert_eq!(p.get(&[BEFORE + BAND, 0, 128]), None);
    }

    #[test]
    fn stages_are_on_or_off() {
        let mut p = Parameters::default();
        assert_eq!(p.sides(), <[Side; 2]>::default());
        // Bands before the compressors, no compressors, none after them, and a limiter.
        assert!(p.set(&[PLAN], &numbers(&[0, 0, 1, 2, 0, 1, 0, 0, 1])));
        assert!(p.set(&[BEFORE, 0], &numbers(&[1, 1, 2])));
        assert!(p.set(&[BEFORE + BAND, 0, 0], &[numbers(&[1]), bytes(&[300.0, 6.0])].concat()));
        assert!(p.set(&[BEFORE + BAND, 0, 1], &[numbers(&[0]), bytes(&[20_000.0, 6.0])].concat()));
        assert!(p.set(&[PRESS, 0], &numbers(&[1, 1, 1])));
        assert!(p.set(&[LIMIT, 1], &[numbers(&[1, 1, 7]), bytes(&[1.0, 60.0, 10.0, -2.0, 4.0])].concat()));
        let [left, right] = p.sides();
        assert_eq!(left.before, [Band { until: 300.0, gain: 6.0 }, Band { until: 20_000.0, gain: 0.0 }]);
        assert!(left.press.is_empty() && left.limit.is_none() && right.before.is_empty());
        assert!(
            right
                .limit
                .is_some_and(|(group, c)| (group, c.ratio, c.threshold, c.gain) == (7, 10.0, -2.0, 4.0))
        );
    }
}
