//! The time of a player: that of the sound while there is some, else that of the computer.

use std::collections::VecDeque;
use std::time::Instant;

use crate::mixer::Track;

#[derive(Default)]
pub struct Clock {
    base: i64,
    since: Option<Instant>,
    speed: Option<f32>,
    /// Frames of the track, and the time in the file that they begin. A file that repeats has several.
    marks: VecDeque<(u64, i64)>,
    /// The sound has ended before the pictures.
    silent: bool,
}

impl Clock {
    pub fn now(&self) -> i64 {
        let passed =
            self.since.map_or(0.0, |s| s.elapsed().as_secs_f64() * f64::from(self.speed.unwrap_or(1.0)));
        self.base + (passed * 1e6) as i64
    }

    pub fn set(&mut self, time: i64) {
        self.base = time;
        self.since = self.since.map(|_| Instant::now());
        self.marks.clear();
        self.silent = false;
    }

    pub fn start(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }

    pub fn stop(&mut self) {
        self.base = self.now();
        self.since = None;
    }

    /// Stops at the time that was heard last. The sound does not tell it after the next start until there is more of it.
    pub fn stop_at(&mut self, time: i64) {
        (self.base, self.since) = (time, None);
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.base = self.now();
        self.since = self.since.map(|_| Instant::now());
        self.speed = Some(speed);
    }

    /// From frame `at` of the track on, the sound is that of `time`.
    pub fn mark(&mut self, at: u64, time: i64) {
        self.marks.push_back((at, time));
        if self.marks.len() > 64 {
            self.marks.pop_front();
        }
    }

    /// The sound is over, and the time goes on without it.
    pub fn go_on_alone(&mut self, time: i64) {
        self.base = time;
        self.since = self.since.map(|_| Instant::now());
        self.silent = true;
    }

    /// The time in the file of what the track plays now. `None` before there is sound.
    pub fn heard(&self, track: &Track) -> Option<i64> {
        if self.silent {
            return None;
        }
        let (played, at) = track.stamp()?;
        let (frame, time) = self.marks.iter().rev().find(|m| m.0 <= played).or(self.marks.front())?;
        let rate = f64::from(track.format().rate);
        let speed = f64::from(track.speed().0);
        // The mixer takes the frames in blocks, so the time between two of them comes from the clock.
        let between = if track.is_playing() { at.elapsed().as_secs_f64().min(0.02) * speed } else { 0.0 };
        Some(time + (((played as f64 - *frame as f64) / rate + between) * 1e6) as i64)
    }
}
