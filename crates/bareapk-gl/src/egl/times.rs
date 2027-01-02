//! `EGL_ANDROID_get_frame_timestamps`: when the last frames of a window were drawn and shown. Libraries that give the frames of a game an
//! even pace ask for it.

use std::collections::VecDeque;

use super::Done;
use super::constants as egl;
use super::display::Egl;
use super::surface::{Place, Surface};

/// Frames whose times somebody can ask for, as many as Android keeps.
const KEPT: usize = 8;

/// A time that has not come yet.
const PENDING: i64 = -2;

/// The clock of a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    /// Nanoseconds of `CLOCK_MONOTONIC`.
    pub now: i64,
    /// Nanoseconds from one picture of the screen to the next.
    pub period: i64,
}

#[derive(Clone, Copy)]
struct Frame {
    id: u64,
    /// When the app wanted it to be seen.
    wanted: i64,
    /// When it was ready and the screen took it.
    taken: i64,
    /// When it is seen, and the picture before it is free.
    seen: i64,
}

/// The times of the last frames.
#[derive(Default)]
pub(super) struct Times {
    /// The app has asked for them before.
    pub is_on: bool,
    frames: VecDeque<Frame>,
}

impl Times {
    pub fn add(&mut self, id: u64, wanted: Option<i64>, clock: Clock) {
        if !self.is_on {
            return;
        }
        let (taken, seen) = (clock.now, clock.now + clock.period);
        self.frames.push_back(Frame { id, wanted: wanted.unwrap_or(taken), taken, seen });
        if self.frames.len() > KEPT {
            self.frames.pop_front();
        }
    }

    fn get(&self, id: u64, what: i32, now: i64) -> Done<i64> {
        let frame = self.frames.iter().find(|f| f.id == id).ok_or(egl::BAD_ACCESS)?;
        let time = match what {
            egl::REQUESTED_PRESENT_TIME_ANDROID => return Ok(frame.wanted),
            egl::RENDERING_COMPLETE_TIME_ANDROID
            | egl::COMPOSITION_LATCH_TIME_ANDROID
            | egl::FIRST_COMPOSITION_START_TIME_ANDROID
            | egl::LAST_COMPOSITION_START_TIME_ANDROID
            | egl::FIRST_COMPOSITION_GPU_FINISHED_TIME_ANDROID => frame.taken,
            egl::DISPLAY_PRESENT_TIME_ANDROID
            | egl::DEQUEUE_READY_TIME_ANDROID
            | egl::READS_DONE_TIME_ANDROID => frame.seen,
            _ => return Err(egl::BAD_PARAMETER),
        };
        Ok(if time > now { PENDING } else { time })
    }
}

/// When the screen takes its next picture, how long it shows one, and how long the way to it is.
fn of_screen(what: i32, clock: Clock) -> Done<i64> {
    Ok(match what {
        egl::COMPOSITE_DEADLINE_ANDROID => clock.now + clock.period - clock.now.rem_euclid(clock.period),
        egl::COMPOSITE_INTERVAL_ANDROID | egl::COMPOSITE_TO_PRESENT_LATENCY_ANDROID => clock.period,
        _ => return Err(egl::BAD_PARAMETER),
    })
}

impl Egl {
    fn timed(&self, display: u64, surface: u64) -> Done<(std::sync::Arc<Surface>, Clock)> {
        self.check(display)?;
        let surface = self.surface(surface)?;
        let Place::Window(window) = &surface.place else { return Err(egl::BAD_SURFACE) };
        let clock = window.clock().ok_or(egl::BAD_SURFACE)?;
        Ok((surface, clock))
    }

    /// `eglGetNextFrameIdANDROID`
    pub fn next_frame(&self, display: u64, surface: u64) -> Done<u64> {
        self.timed(display, surface).map(|(surface, _)| surface.next_frame())
    }

    /// `eglGetCompositorTimingANDROID` for one number.
    pub fn screen_time(&self, display: u64, surface: u64, what: i32) -> Done<i64> {
        of_screen(what, self.timed(display, surface)?.1)
    }

    /// `eglGetFrameTimestampsANDROID` for one number.
    pub fn frame_time(&self, display: u64, surface: u64, frame: u64, what: i32) -> Done<i64> {
        let (surface, clock) = self.timed(display, surface)?;
        surface.with_times(|times| {
            if times.is_on { times.get(frame, what, clock.now) } else { Err(egl::BAD_SURFACE) }
        })
    }

    /// Whether one of both kinds of times exists for a window.
    pub fn has_time(&self, display: u64, surface: u64, what: i32, of_frame: bool) -> Done<bool> {
        let (_, clock) = self.timed(display, surface)?;
        let of_frames = egl::REQUESTED_PRESENT_TIME_ANDROID..=egl::READS_DONE_TIME_ANDROID;
        Ok(if of_frame { of_frames.contains(&what) } else { of_screen(what, clock).is_ok() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_seen_one_picture_later() {
        let mut times = Times::default();
        times.add(1, None, Clock { now: 5, period: 10 });
        assert_eq!(times.get(1, egl::RENDERING_COMPLETE_TIME_ANDROID, 9), Err(egl::BAD_ACCESS));
        times.is_on = true;
        for id in 2..=10 {
            times.add(id, (id == 10).then_some(77), Clock { now: id as i64 * 10, period: 10 });
        }
        assert_eq!(times.get(2, egl::RENDERING_COMPLETE_TIME_ANDROID, 200), Err(egl::BAD_ACCESS));
        assert_eq!(times.get(10, egl::RENDERING_COMPLETE_TIME_ANDROID, 101), Ok(100));
        assert_eq!(times.get(10, egl::DISPLAY_PRESENT_TIME_ANDROID, 101), Ok(PENDING));
        assert_eq!(times.get(10, egl::DISPLAY_PRESENT_TIME_ANDROID, 110), Ok(110));
        assert_eq!(times.get(10, egl::REQUESTED_PRESENT_TIME_ANDROID, 0), Ok(77));
        assert_eq!(times.get(10, egl::COMPOSITE_INTERVAL_ANDROID, 0), Err(egl::BAD_PARAMETER));
        let clock = Clock { now: 25, period: 10 };
        assert_eq!(of_screen(egl::COMPOSITE_DEADLINE_ANDROID, clock), Ok(30));
    }
}
