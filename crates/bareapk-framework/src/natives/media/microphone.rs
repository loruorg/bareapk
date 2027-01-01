//! The microphone, and the sound of the device in its place. The app hears the room only when the user has asked for that with the
//! options of the session. Else it gets silence, at the speed of a real microphone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_media::ear::Ear;
use bareapk_media::mixer::{Format, Frame};
use bareapk_media::pcm::Sample;
use bareapk_vm::Vm;
use parking_lot::Mutex;

use super::echo::Echo;
use crate::session::{self, Session};

const PERMISSION: &str = "android.permission.RECORD_AUDIO";
/// For the sound of the device. Apps cannot get it.
const OWN_PERMISSION: &str = "android.permission.CAPTURE_AUDIO_OUTPUT";

/// What is recorded.
enum Source {
    /// Silence, at the speed of a real microphone.
    Nothing,
    /// The microphone of the computer.
    Room(Weak<Session>),
    /// What the device plays itself.
    Device(Weak<Session>),
}

/// What gives the frames of a recording that runs.
enum Heard {
    Nothing,
    Room(Ear),
    Device(Echo),
}

struct State {
    /// When it was turned on, or `None`.
    since: Option<Instant>,
    /// Frames of silence that were read since then, or that were lost because nobody did.
    read: u64,
    heard: Heard,
}

/// A recording from the microphone.
pub(crate) struct Microphone {
    pub format: Format,
    /// Frames of the buffer.
    pub frames: usize,
    source: Source,
    muted: Arc<Muted>,
    state: Mutex<State>,
}

/// Whether the app has turned the microphone off. It still takes its time then.
#[derive(Default)]
struct Muted(AtomicBool);

fn muted(vm: &Vm) -> Arc<Muted> {
    vm.extension_or(|| {
        Muted(AtomicBool::new(super::device(vm).is_some_and(|d| d.is_deaf.load(Ordering::Relaxed))))
    })
}

/// Turns the microphone off or on for all recordings of a process.
pub(super) fn set_muted(vm: &Vm, on: bool) {
    muted(vm).0.store(on, Ordering::Relaxed);
}

pub(crate) fn is_muted(vm: &Vm) -> bool {
    muted(vm).0.load(Ordering::Relaxed)
}

/// True when the app has the permission for the microphone.
pub(crate) fn is_allowed(vm: &Vm) -> bool {
    session::of(vm).is_some_and(|s| s.may(PERMISSION))
}

impl Microphone {
    /// `None` when the app has no permission for it.
    pub fn new(vm: &Vm, format: Format, frames: usize) -> Option<Microphone> {
        let session = session::of(vm).filter(|s| s.options.microphone);
        let source = session.map_or(Source::Nothing, |session| Source::Room(Arc::downgrade(&session)));
        is_allowed(vm).then(|| Microphone::with(source, muted(vm), format, frames))
    }

    /// A recording of what the device plays. `None` for somebody who may not have that.
    pub fn of_device(vm: &Vm, format: Format, frames: usize) -> Option<Microphone> {
        let session = session::of(vm).filter(|s| s.may(OWN_PERMISSION) && is_allowed(vm))?;
        // The switch of the microphone is not for it.
        Some(Microphone::with(Source::Device(Arc::downgrade(&session)), Arc::default(), format, frames))
    }

    fn with(source: Source, muted: Arc<Muted>, format: Format, frames: usize) -> Microphone {
        let state = Mutex::new(State { since: None, read: 0, heard: Heard::Nothing });
        Microphone { format, frames, source, muted, state }
    }

    pub fn start(&self) {
        let listen = |own: Weak<Session>| {
            let tell = move |why: String| {
                if let Some(session) = own.upgrade() {
                    session.log_error("AudioRecord", &format!("the app hears silence: {why}"));
                }
            };
            let fail = tell.clone();
            Ear::new(self.format.rate, self.frames, move |e| fail(e.to_string()))
                .map_or_else(
                    |e| {
                        tell(e.to_string());
                        Heard::Nothing
                    },
                    Heard::Room,
                )
        };
        let heard = match &self.source {
            Source::Nothing => Heard::Nothing,
            Source::Room(session) => listen(session.clone()),
            Source::Device(session) => Heard::Device(Echo::new(session.clone(), self.format.rate)),
        };
        *self.state.lock() = State { since: Some(Instant::now()), read: 0, heard };
    }

    pub fn stop(&self) {
        let mut s = self.state.lock();
        (s.since, s.heard) = (None, Heard::Nothing);
    }

    /// Frames that it has made since the start. `None` when it is off.
    pub fn made(&self) -> Option<u64> {
        let s = self.state.lock();
        let since = s.since?;
        Some(if let Heard::Room(ear) = &s.heard { ear.total() } else { self.silent(since) })
    }

    /// Frames of silence since a moment.
    fn silent(&self, since: Instant) -> u64 {
        (since.elapsed().as_secs_f64() * f64::from(self.format.rate)) as u64
    }

    /// Appends up to `count` frames that are there, and returns their number.
    fn take(&self, count: usize, out: &mut Vec<u8>) -> Option<usize> {
        let mut s = self.state.lock();
        let since = s.since?;
        if let Heard::Room(ear) = &s.heard {
            let frames = ear.take(count);
            let muted = self.muted.0.load(Ordering::Relaxed);
            frames.iter().for_each(|f| self.write(if muted { [0.0; 2] } else { *f }, out));
            return Some(frames.len());
        }
        let made = self.silent(since);
        // What does not fit into the buffer is lost.
        s.read = s.read.max(made.saturating_sub(self.frames as u64));
        let taken = (made.saturating_sub(s.read) as usize).min(count);
        s.read += taken as u64;
        if let Heard::Device(echo) = &mut s.heard {
            echo.take(taken).into_iter().for_each(|f| self.write(f, out));
            return Some(taken);
        }
        // Samples of one byte have their middle at 128.
        let quiet = if self.format.sample == Sample::U8 { 128 } else { 0 };
        out.resize(out.len() + taken * self.format.frame_size(), quiet);
        Some(taken)
    }

    /// Writes a frame as the app wants it. Channels that a microphone does not have are silent.
    fn write(&self, [left, right]: Frame, out: &mut Vec<u8>) {
        let channels = self.format.channels();
        if channels == 1 {
            return self.format.sample.write((left + right) / 2.0, out);
        }
        for value in [left, right].into_iter().chain(std::iter::repeat(0.0)).take(channels) {
            self.format.sample.write(value, out);
        }
    }

    /// Reads whole frames, and returns their bytes. `None` waits until all are there, or the microphone is off. `part` hears
    /// of the frames of each part when it comes.
    pub fn read(&self, count: usize, wait: Option<Duration>, mut part: impl FnMut(usize)) -> Vec<u8> {
        let start = Instant::now();
        let (mut done, mut out) = (0, Vec::new());
        while let Some(taken) = self.take(count - done, &mut out) {
            done += taken;
            part(taken);
            let left = wait.map_or(Duration::MAX, |w| w.saturating_sub(start.elapsed()));
            if done == count || left.is_zero() {
                break;
            }
            let rest = (count - done) as f64 / f64::from(self.format.rate);
            std::thread::sleep(Duration::from_secs_f64(rest.clamp(0.001, 0.02)).min(left));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_takes_its_time() {
        let m = Microphone::with(
            Source::Nothing,
            Arc::default(),
            Format { rate: 8000, places: 1, sample: Sample::I16 },
            800,
        );
        assert_eq!((m.read(10, None, |_| ()).len(), m.made()), (0, None));
        m.start();
        let start = Instant::now();
        let mut parts = 0;
        assert_eq!(m.read(400, None, |n| parts += n), [0; 800]);
        assert!(parts == 400 && start.elapsed() >= Duration::from_millis(49));
        std::thread::sleep(Duration::from_millis(150));
        // The buffer has 0.1 s.
        assert_eq!(m.read(8000, Some(Duration::ZERO), |_| ()).len(), 1600);
        m.stop();
        assert_eq!(m.made(), None);
    }

    #[test]
    fn a_frame_gets_the_channels_of_the_app() {
        let write = |places| {
            let m = Microphone::with(
                Source::Nothing,
                Arc::default(),
                Format { rate: 8000, places, sample: Sample::I16 },
                800,
            );
            let mut out = Vec::new();
            m.write([0.5, 0.25], &mut out);
            bytemuck::pod_collect_to_vec::<u8, i16>(&out)
        };
        assert_eq!(write(1), [12288]);
        assert_eq!(write(3), [16384, 8192]);
        assert_eq!(write(7), [16384, 8192, 0]);
    }
}
