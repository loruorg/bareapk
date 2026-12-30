//! When the parts of a start were done, from the wish of a person to the first picture.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant, UNIX_EPOCH};

use bareapk_control::StartPart;
use bareapk_os::{Usage, usage};
use parking_lot::Mutex;

/// The parts of a start. Each one ends where the next begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// The process, the program and the message with the options.
    Process,
    /// The platform folder, the archives of the app and their choice.
    Files,
    /// Files, properties and identity of the device.
    Kernel,
    /// The tables of native methods.
    Natives,
    /// The runtime of Java.
    Runtime,
    /// Resources, manifest, signature and libraries of the app. Another thread reads them while the runtime starts, so of
    /// the two the one that is done first hides behind the other.
    App,
    /// What the first process of a phone does for all others.
    Zygote,
    /// `ActivityThread` up to the call that asks what to run.
    Attach,
    /// Providers and `Application` of the app.
    Application,
    /// The first activity up to its window: `onCreate`, `onStart`, `onResume`.
    Activity,
    /// The wait for the first tick of the screen, and the measuring of the views.
    Measure,
    /// Layout, and what the views draw.
    Draw,
    /// The pixels, and the way to the host.
    Picture,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Process => "process",
            Part::Files => "files",
            Part::Kernel => "kernel",
            Part::Natives => "natives",
            Part::Runtime => "runtime",
            Part::App => "app",
            Part::Zygote => "zygote",
            Part::Attach => "attach",
            Part::Application => "application",
            Part::Activity => "activity",
            Part::Measure => "measure",
            Part::Draw => "draw",
            Part::Picture => "picture",
        }
    }
}

struct Mark {
    part: Part,
    at: Duration,
    usage: Usage,
}

pub(crate) struct Timeline {
    /// Time that had passed when the clock of this process started.
    before: Duration,
    start: Instant,
    marks: Mutex<Vec<Mark>>,
    /// The first picture is there, so nobody counts any more.
    done: AtomicBool,
}

/// A wish that is older than this has a wrong clock behind it.
const OLDEST: Duration = Duration::from_secs(60);

impl Timeline {
    /// `asked_at` is in microseconds since 1970.
    pub fn new(asked_at: Option<u64>) -> Self {
        let now = UNIX_EPOCH.elapsed().unwrap_or_default();
        let before = asked_at.and_then(|at| now.checked_sub(Duration::from_micros(at)));
        let new = Self {
            before: before.filter(|b| *b < OLDEST).unwrap_or_default(),
            start: Instant::now(),
            marks: Mutex::default(),
            done: AtomicBool::new(false),
        };
        new.end(Part::Process);
        new
    }

    /// The time since somebody asked for the app.
    pub fn elapsed(&self) -> Duration {
        self.before + self.start.elapsed()
    }

    /// A part is done. Only the first time counts.
    pub fn end(&self, part: Part) {
        if self.done.load(Relaxed) {
            return;
        }
        let (at, usage) = (self.elapsed(), usage());
        let mut marks = self.marks.lock();
        if marks.iter().all(|m| m.part != part) {
            marks.push(Mark { part, at, usage });
        }
        if part == Part::Picture {
            self.done.store(true, Relaxed);
        }
    }

    /// What each part took. Parts that an app does not have are missing.
    pub fn parts(&self) -> Vec<StartPart> {
        let (mut at, mut used) = (Duration::ZERO, Usage::default());
        let millis = |d: Duration| (d.as_secs_f64() * 1e5).round() / 100.0;
        self.marks
            .lock()
            .iter()
            .map(|mark| {
                let part = StartPart {
                    name: mark.part.name().into(),
                    ms: millis(mark.at.saturating_sub(at)),
                    cpu_ms: millis(mark.usage.cpu.saturating_sub(used.cpu)),
                    page_faults: mark.usage.faults.saturating_sub(used.faults),
                };
                (at, used) = (mark.at, mark.usage);
                part
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_follow_each_other() {
        let asked = (UNIX_EPOCH.elapsed().unwrap() - Duration::from_millis(500)).as_micros() as u64;
        let line = Timeline::new(Some(asked));
        std::thread::sleep(Duration::from_millis(20));
        line.end(Part::Files);
        line.end(Part::Files);
        line.end(Part::Picture);
        line.end(Part::Draw);
        let parts = line.parts();
        assert_eq!(
            parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["process", "files", "picture"]
        );
        assert!(parts[0].ms >= 500.0 && parts[1].ms >= 20.0, "{parts:?}");
        let sum: f64 = parts.iter().map(|p| p.ms).sum();
        assert!(sum <= line.elapsed().as_secs_f64() * 1000.0 + 1.0);
        // A clock that was changed gives no time from before.
        assert!(Timeline::new(Some(u64::MAX)).parts()[0].ms < 100.0);
    }
}
