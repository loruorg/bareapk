//! Surfaces of the app as windows of EGL.

use std::sync::Arc;

use bareapk_gl::egl::{Frame, Window};
use bareapk_os::Os;

use crate::guest::window::Window as GuestWindow;
use crate::natives::view::surface::Target;
use crate::session::Session;

/// A surface that OpenGL draws into.
pub(super) struct SurfaceWindow {
    target: Target,
    /// The window of machine code, which can have set another size.
    guest: Option<Arc<GuestWindow>>,
    os: Arc<Os>,
}

impl SurfaceWindow {
    pub fn new(target: Target, guest: Option<Arc<GuestWindow>>, session: &Session) -> Self {
        Self { target, guest, os: session.os.clone() }
    }
}

impl Window for SurfaceWindow {
    fn size(&self) -> (u32, u32) {
        let (width, height) = self.guest.as_ref().map_or_else(|| self.target.size(), |g| g.size());
        (width.max(0) as u32, height.max(0) as u32)
    }

    fn set_format(&self, _visual: i32) {}

    fn show(&self, frame: Frame, paced: bool) {
        self.target.present_drawn(frame);
        self.target.queue_buffer(self.os.monotonic_nanos());
        if paced {
            self.target.wait_for_buffer(self.os.monotonic_nanos());
        }
    }

    fn number(&self) -> u64 {
        Arc::as_ptr(&self.target.layer) as u64
    }

    fn is_large(&self) -> bool {
        self.target.fills_window()
    }
}
