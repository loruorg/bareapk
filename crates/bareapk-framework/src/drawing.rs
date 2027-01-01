//! With what the app draws by itself. There is no Vulkan here yet, and an app that has no other way to its pictures stays
//! empty or crashes. A person must read why.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use bareapk_control::{ExitReason, LogLevel};

use crate::session::Session;

const NO_VULKAN: &str = "The app asked for Vulkan, which BareAPK does not have yet, and it has not begun to draw with OpenGL \
                         ES since then. An app that has only Vulkan cannot run here.";

/// An engine that has another way takes it in this time.
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Drawing {
    asked: AtomicBool,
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
        let is_stuck = self.asked.load(Relaxed) && !self.has_context.load(Relaxed);
        (is_stuck && !self.told.swap(true, Relaxed)).then_some(NO_VULKAN)
    }

    /// The end of the app, with the sentence before the trace of a crash.
    pub fn explain(&self, reason: ExitReason) -> ExitReason {
        let is_stuck = self.asked.load(Relaxed) && !self.has_context.load(Relaxed);
        match reason {
            ExitReason::Crashed { trace } if is_stuck => {
                ExitReason::Crashed { trace: format!("{NO_VULKAN}\n\n{trace}") }
            }
            other => other,
        }
    }
}

/// Notes that the app has asked for Vulkan and got none.
pub(crate) fn note_vulkan(session: &Arc<Session>) {
    if session.drawing.asked.swap(true, Relaxed) {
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
        drawing.asked.store(true, Relaxed);
        assert_eq!((drawing.news(), drawing.news()), (Some(NO_VULKAN), None));
        let ExitReason::Crashed { trace } = drawing.explain(crash()) else { panic!("another reason") };
        assert!(trace.starts_with(NO_VULKAN) && trace.ends_with("signal 11"), "{trace}");
        assert_eq!(drawing.explain(ExitReason::Finished { code: 0 }), ExitReason::Finished { code: 0 });
        // Most engines go on with OpenGL ES.
        drawing.note_context();
        assert_eq!(drawing.explain(crash()), crash());
    }
}
