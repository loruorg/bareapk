//! With what the app draws by itself. An app that finds no Vulkan and has no other way to its pictures stays empty or crashes. A
//! person must read why.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bareapk_control::{ExitReason, LogLevel};

use crate::session::Session;

/// Why an app has no Vulkan.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NoVulkan {
    /// Its code has 32 bits.
    Narrow,
    /// The session must not use the graphics card.
    Software,
    /// The app has code for OpenGL ES.
    OtherWay,
    NoDriver,
}

impl NoVulkan {
    fn text(self) -> &'static str {
        match self {
            Self::Narrow => {
                "The app needs Vulkan to draw, and BareAPK has Vulkan only for apps with 64-bit code."
            }
            Self::Software => {
                "The app needs Vulkan to draw, and this session runs without the graphics card."
            }
            Self::OtherWay => {
                "The app asked for Vulkan, got none, and has not begun to draw with OpenGL ES since then."
            }
            Self::NoDriver if cfg!(target_os = "macos") => {
                "The app needs Vulkan to draw. `bareapk setup --vulkan` gets it for this Mac."
            }
            Self::NoDriver => {
                "The app needs Vulkan to draw, and this computer has no graphics driver with Vulkan."
            }
        }
    }
}

/// An engine that has another way takes it in this time.
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Drawing {
    /// The app has asked for Vulkan and got none.
    asked: OnceLock<NoVulkan>,
    /// A context of OpenGL ES exists, or did.
    has_context: AtomicBool,
    told: AtomicBool,
}

impl Drawing {
    pub fn note_context(&self) {
        self.has_context.store(true, Relaxed);
    }

    /// The sentence, once, for an app that has found no other way.
    fn news(&self) -> Option<&'static str> {
        self.stuck().filter(|_| !self.told.swap(true, Relaxed))
    }

    fn stuck(&self) -> Option<&'static str> {
        self.asked.get().filter(|_| !self.has_context.load(Relaxed)).map(|why| why.text())
    }

    /// The end of the app, with the sentence before the trace of a crash.
    pub fn explain(&self, reason: ExitReason) -> ExitReason {
        match (reason, self.stuck()) {
            (ExitReason::Crashed { trace }, Some(why)) => {
                ExitReason::Crashed { trace: format!("{why}\n\n{trace}") }
            }
            (other, _) => other,
        }
    }
}

/// Notes that the app has asked for Vulkan and got none.
pub(crate) fn note_vulkan(session: &Arc<Session>, why: NoVulkan) {
    if session.drawing.asked.set(why).is_err() {
        return;
    }
    let session = Arc::downgrade(session);
    let look = move || {
        std::thread::sleep(PATIENCE);
        if let Some(session) = session.upgrade() {
            tell(&session);
        }
    };
    // Without the thread, the log has the sentence at the end of the app.
    let _ = std::thread::Builder::new().name("look for pictures".into()).spawn(look);
}

/// Writes the sentence into the log if it is true.
pub(crate) fn tell(session: &Session) {
    if let Some(news) = session.drawing.news() {
        session.log.write(0, LogLevel::Error, "BareAPK".into(), news.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_app_without_another_way_reads_about_vulkan() {
        let crash = || ExitReason::Crashed { trace: "signal 11".into() };
        let drawing = Drawing::default();
        assert_eq!((drawing.news(), drawing.explain(crash())), (None, crash()));
        drawing.asked.set(NoVulkan::Narrow).unwrap();
        let why = NoVulkan::Narrow.text();
        assert_eq!((drawing.news(), drawing.news()), (Some(why), None));
        let ExitReason::Crashed { trace } = drawing.explain(crash()) else { panic!("another reason") };
        assert!(trace.starts_with(why) && trace.ends_with("signal 11"), "{trace}");
        assert_eq!(drawing.explain(ExitReason::Finished { code: 0 }), ExitReason::Finished { code: 0 });
        // Most engines go on with OpenGL ES.
        drawing.note_context();
        assert_eq!(drawing.explain(crash()), crash());
    }
}
