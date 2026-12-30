//! The microphone. It gives silence, at the speed of a real one: the program does not listen to the room of the user.

use std::time::{Duration, Instant};

use parking_lot::Mutex;

struct State {
    /// When it was turned on, or `None`.
    since: Option<Instant>,
    /// Frames that were read since then, or that were lost because nobody did.
    read: u64,
}

/// A recording from the microphone.
pub(crate) struct Microphone {
    pub rate: u32,
    /// Frames of the buffer.
    pub frames: usize,
    state: Mutex<State>,
}

impl Microphone {
    pub fn new(rate: u32, frames: usize) -> Microphone {
        Microphone { rate, frames, state: Mutex::new(State { since: None, read: 0 }) }
    }

    pub fn start(&self) {
        *self.state.lock() = State { since: Some(Instant::now()), read: 0 };
    }

    pub fn stop(&self) {
        self.state.lock().since = None;
    }

    pub fn is_on(&self) -> bool {
        self.state.lock().since.is_some()
    }

    /// Frames that it has made since the start. `None` when it is off.
    pub fn made(&self) -> Option<u64> {
        let since = self.state.lock().since?;
        Some((since.elapsed().as_secs_f64() * f64::from(self.rate)) as u64)
    }

    /// Takes up to `count` frames that are there.
    fn take(&self, count: usize) -> Option<usize> {
        let made = self.made()?;
        let mut s = self.state.lock();
        // What does not fit into the buffer is lost.
        s.read = s.read.max(made.saturating_sub(self.frames as u64));
        let taken = (made.saturating_sub(s.read) as usize).min(count);
        s.read += taken as u64;
        Some(taken)
    }

    /// Reads whole frames and returns their number. `None` waits until all are there, or the microphone is off. `part` hears
    /// of each part when it comes.
    pub fn read(&self, count: usize, wait: Option<Duration>, mut part: impl FnMut(usize)) -> usize {
        let start = Instant::now();
        let mut done = 0;
        while let Some(taken) = self.take(count - done) {
            done += taken;
            part(taken);
            let left = wait.map_or(Duration::MAX, |w| w.saturating_sub(start.elapsed()));
            if done == count || left.is_zero() {
                break;
            }
            let rest = (count - done) as f64 / f64::from(self.rate);
            std::thread::sleep(Duration::from_secs_f64(rest.clamp(0.001, 0.02)).min(left));
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_takes_its_time() {
        let m = Microphone::new(8000, 800);
        assert_eq!((m.read(10, None, |_| ()), m.made()), (0, None));
        m.start();
        let start = Instant::now();
        let mut parts = 0;
        assert_eq!(m.read(400, None, |n| parts += n), 400);
        assert!(parts == 400 && start.elapsed() >= Duration::from_millis(49));
        std::thread::sleep(Duration::from_millis(150));
        // The buffer has 0.1 s.
        assert_eq!(m.read(8000, Some(Duration::ZERO), |_| ()), 800);
        m.stop();
        assert!(!m.is_on());
    }
}
