//! Times in which the computer stood still. An app cannot answer then, and that is no fault of the app.
//!
//! A thread that only sleeps wakes up late when no processor is free. Linux also counts the time in which nothing went on
//! because everything waited for the disk or for memory.

use std::sync::{Mutex, Once, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

const BEAT: Duration = Duration::from_millis(250);
/// Shorter ones are usual on a busy computer, and nobody notices them.
const LEAST_MS: u64 = 100;

static STOPS: Mutex<Stops> = Mutex::new(Stops(Vec::new()));

/// In milliseconds since 1970, as in the log of an app.
#[derive(Clone, Copy, Debug)]
struct Stop {
    end: u64,
    length: u64,
}

/// All stops until now, the last one at the end.
#[derive(Clone, Debug, Default)]
pub struct Stops(Vec<Stop>);

impl Stops {
    #[cfg(test)]
    pub fn of(stops: &[(u64, u64)]) -> Self {
        Self(stops.iter().map(|&(end, length)| Stop { end, length }).collect())
    }

    /// How much of a time the computer stood still.
    pub fn between(&self, from: u64, to: u64) -> Duration {
        let later = self.0.iter().rev().take_while(|stop| stop.end > from);
        let part = |stop: &Stop| to.min(stop.end).saturating_sub(from.max(stop.end - stop.length));
        Duration::from_millis(later.map(part).sum())
    }
}

/// Begins to watch the computer, once for the whole program.
pub fn watch() {
    static START: Once = Once::new();
    START.call_once(|| {
        std::thread::spawn(|| {
            let mut waited = pressure();
            loop {
                let start = Instant::now();
                std::thread::sleep(BEAT);
                let late = (start.elapsed().saturating_sub(BEAT)).as_millis() as u64;
                let before = std::mem::replace(&mut waited, pressure());
                let gain = waited.iter().zip(before).map(|(now, before)| now.saturating_sub(before) / 1000);
                let length = gain.fold(late, u64::max);
                if length >= LEAST_MS {
                    all().0.push(Stop { end: now(), length });
                }
            }
        });
    });
}

fn all() -> std::sync::MutexGuard<'static, Stops> {
    STOPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The stops until now, with one that has ended a moment ago.
pub fn known() -> Stops {
    std::thread::sleep(BEAT * 2);
    all().clone()
}

fn now() -> u64 {
    UNIX_EPOCH.elapsed().map_or(0, |time| time.as_millis() as u64)
}

/// Microseconds in which everything waited for the disk, and for memory. Zero on systems that do not count them.
fn pressure() -> [u64; 2] {
    ["/proc/pressure/io", "/proc/pressure/memory"]
        .map(|file| std::fs::read_to_string(file).ok().and_then(|text| full(&text)).unwrap_or(0))
}

fn full(text: &str) -> Option<u64> {
    text.lines().find_map(|line| line.strip_prefix("full "))?.split_once("total=")?.1.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_part_of_a_stop_in_a_time() {
        let stops = Stops::of(&[(1000, 200), (5000, 3000), (9000, 500)]);
        let millis = |from, to| stops.between(from, to).as_millis();
        assert_eq!(millis(0, 10_000), 3700);
        assert_eq!(millis(3000, 4000), 1000);
        assert_eq!(millis(5000, 8000), 0);
        assert_eq!(millis(8700, 8900), 200);
        assert_eq!(Stops::default().between(0, 10_000), Duration::ZERO);
    }

    #[test]
    fn reads_the_waits_of_linux() {
        let text = "some avg10=4.55 avg60=1.34 avg300=1.53 total=5108\nfull avg10=3.13 avg60=7.96 avg300=14.46 total=1441\n";
        assert_eq!(full(text), Some(1441));
        assert_eq!(full("some avg10=0.00 total=5\n"), None);
    }
}
