//! Surfaces of the app as windows of EGL.

use std::sync::Arc;
use std::time::Duration;

use bareapk_gl::egl::{Frame, Window};
use bareapk_os::Os;
use parking_lot::Mutex;

use crate::guest::window::Window as GuestWindow;
use crate::natives::view::surface::Target;
use crate::screen::Content;
use crate::session::Session;

/// A surface that OpenGL draws into.
pub(super) struct SurfaceWindow {
    target: Target,
    /// The window of machine code, which can have set another size.
    guest: Option<Arc<GuestWindow>>,
    session: Arc<Session>,
    os: Arc<Os>,
    /// The number of the tick of the screen that took the last picture.
    tick: Mutex<i64>,
}

impl SurfaceWindow {
    pub fn new(target: Target, guest: Option<Arc<GuestWindow>>, session: Arc<Session>) -> Self {
        let os = session.os.clone();
        Self { target, guest, session, os, tick: Mutex::new(0) }
    }

    /// Waits for the next tick of the screen when the present one has a picture already.
    fn wait(&self) {
        let rate = self.session.device.state().display.refresh_rate;
        let interval = (1e9 / f64::from(rate.clamp(1.0, 1000.0))) as i64;
        let mut last = self.tick.lock();
        let now = self.os.monotonic_nanos();
        if now / interval > *last {
            *last = now / interval;
            return;
        }
        *last += 1;
        // A clock that was turned back must not stop the app for long.
        let left = (*last * interval - now).clamp(0, interval * 2);
        std::thread::sleep(Duration::from_nanos(left as u64));
    }
}

impl Window for SurfaceWindow {
    fn size(&self) -> (u32, u32) {
        let (width, height) = self.guest.as_ref().map_or_else(|| self.target.size(), |g| g.size());
        (width.max(0) as u32, height.max(0) as u32)
    }

    fn set_format(&self, _visual: i32) {}

    fn show(&self, frame: Frame, paced: bool) {
        let (width, height) = self.target.size();
        if (frame.width as i32, frame.height as i32) == (width, height) {
            self.target.present_content(Content::of_frame(frame));
        } else {
            let picture = Content::of_frame(frame).picture();
            self.target.present_scaled(&picture);
        }
        if paced {
            self.wait();
        }
    }

    fn number(&self) -> u64 {
        Arc::as_ptr(&self.target.layer) as u64
    }
}
