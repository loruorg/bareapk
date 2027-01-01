//! How even the pictures of a film are.

use std::time::Duration;

use super::Shot;

/// How many refreshes each picture stayed.
pub struct Pace {
    /// For 1, 2, 3 and more refreshes.
    pub steps: [usize; 4],
    pub pictures: usize,
    /// Pictures that stayed for another time than most.
    pub uneven: usize,
    pub median: Duration,
    /// Only one of 100 pictures stayed longer.
    pub late: Duration,
}

/// The value below which a part of all values lie.
pub fn rank(sorted: &[Duration], part: f32) -> Duration {
    let at = (sorted.len().saturating_sub(1) as f32 * part).round() as usize;
    sorted.get(at).copied().unwrap_or_default()
}

fn refreshes(time: Duration, rate: u32) -> usize {
    (time.as_secs_f64() * f64::from(rate)).round() as usize
}

/// How long each picture of a film stayed on a screen with so many refreshes in a second. None when it has not changed.
pub fn pace(shots: &[Shot], rate: u32) -> Option<Pace> {
    // A compositor can draw the same picture again, for example when a pointer moves under it.
    let mut seen: Vec<Duration> = Vec::new();
    let mut last = None;
    for shot in shots {
        if last.replace(shot.sum) != Some(shot.sum) {
            seen.push(shot.at);
        }
    }
    let mut times: Vec<Duration> = seen.windows(2).map(|w| w[1].saturating_sub(w[0])).collect();
    let stays: Vec<usize> = times.iter().map(|t| refreshes(*t, rate).max(1)).collect();
    let mut steps = [0; 4];
    stays.iter().for_each(|n| steps[(*n).min(4) - 1] += 1);
    let usual =
        (1..=stays.iter().copied().max()?).max_by_key(|n| stays.iter().filter(|s| *s == n).count())?;
    times.sort();
    Some(Pace {
        steps,
        pictures: times.len(),
        uneven: stays.iter().filter(|n| **n != usual).count(),
        median: rank(&times, 0.5),
        late: rank(&times, 0.99),
    })
}

/// The number that the app `even` of tests/fixtures/apps has drawn: fields from left to right, the first one light, then
/// twelve bits with the smallest first, then a dark one.
fn number(shot: &Shot) -> Option<u32> {
    const FIELDS: u32 = 14;
    let is_light = |i: u32| shot.light((i as f32 + 0.5) / FIELDS as f32, 0.3) > 127;
    (is_light(0) && !is_light(FIELDS - 1)).then(|| (0..12).map(|i| u32::from(is_light(i + 1)) << i).sum())
}

/// What a screen has shown of the pictures of the app `even`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count {
    /// Pictures that the app has drawn.
    pub drawn: u32,
    /// Refreshes without a new picture.
    pub doubled: u32,
    /// Pictures that nobody saw.
    pub lost: u32,
}

/// Reads the numbers of the app `even` from a film. None when it has not drawn them.
pub fn count(shots: &[Shot], rate: u32) -> Option<Count> {
    let seen: Vec<(Duration, u32)> = shots.iter().filter_map(|s| Some((s.at, number(s)?))).collect();
    let (mut drawn, mut doubled, mut lost) = (0, 0, 0);
    for pair in seen.windows(2) {
        let stayed = refreshes(pair[1].0.saturating_sub(pair[0].0), rate) as u32;
        let new = (pair[1].1 + 4096 - pair[0].1) % 4096;
        drawn += new;
        doubled += stayed.saturating_sub(new);
        lost += new.saturating_sub(stayed.max(1));
    }
    (seen.len() > 1).then_some(Count { drawn, doubled, lost })
}

#[cfg(test)]
mod tests {
    use super::{super::GRID, *};

    /// A picture with a number at a refresh of a screen with 60 of them.
    fn shot(refresh: u32, number: u32) -> Shot {
        let (columns, rows) = GRID;
        let field = |x: u32| match x / (columns / 14) {
            0 => 255,
            i @ 1..13 => 255 * (number >> (i - 1) & 1) as u8,
            _ => 0,
        };
        let grid = (0..rows).flat_map(|_| (0..columns).map(field)).collect();
        Shot { at: Duration::from_secs_f64(f64::from(refresh) / 60.0), sum: number.into(), grid }
    }

    #[test]
    fn an_even_film_has_no_faults() {
        let shots: Vec<_> = (0..120).map(|i| shot(i, i + 4090)).collect();
        let p = pace(&shots, 60).unwrap();
        assert_eq!((p.pictures, p.uneven, p.steps), (119, 0, [119, 0, 0, 0]));
        assert_eq!(refreshes(p.late, 60), 1);
        assert_eq!(count(&shots, 60), Some(Count { drawn: 119, doubled: 0, lost: 0 }));
    }

    #[test]
    fn doubled_and_lost_pictures_are_counted() {
        // The second picture stays for three refreshes, and the numbers 3 and 4 are never seen.
        let shots = [shot(0, 1), shot(1, 2), shot(4, 5), shot(5, 6), shot(6, 7)];
        let p = pace(&shots, 60).unwrap();
        assert_eq!((p.pictures, p.uneven, p.steps), (4, 1, [3, 0, 1, 0]));
        assert_eq!(
            count(&shots, 60),
            Some(Count { drawn: 6, doubled: 0, lost: 0 }),
            "as many pictures as refreshes"
        );
        let shots = [shot(0, 1), shot(3, 2), shot(4, 5)];
        assert_eq!(count(&shots, 60), Some(Count { drawn: 4, doubled: 2, lost: 2 }));
        assert!(pace(&shots[..1], 60).is_none() && count(&shots[..1], 60).is_none());
    }
}
