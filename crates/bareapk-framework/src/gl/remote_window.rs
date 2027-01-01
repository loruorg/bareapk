//! Surfaces of the app as windows of EGL, whose pictures the host shows by itself.

use std::sync::Arc;

use bareapk_gl::remote::{Frame, Window};
use bareapk_os::Os;

use crate::natives::view::surface::Target;
use crate::session::Session;

/// A surface that OpenGL draws into.
pub(super) struct SurfaceWindow {
    target: Target,
    os: Arc<Os>,
}

impl SurfaceWindow {
    pub fn new(target: Target, session: &Session) -> Self {
        Self { target, os: session.os.clone() }
    }
}

impl Window for SurfaceWindow {
    fn size(&self) -> (u32, u32) {
        let (width, height) = self.target.size();
        (width.max(0) as u32, height.max(0) as u32)
    }

    fn set_format(&self, _visual: i32) {}

    fn show(&self, frame: Frame, time: Option<i64>, paced: bool) {
        // The screen has a hole at the place of the picture. It changes only when the place does.
        if !self.target.count_same(&frame) {
            self.target.at(time).present_drawn(frame);
        }
        self.target.queue_buffer(self.os.monotonic_nanos());
        if paced {
            self.target.wait_for_buffer(self.os.monotonic_nanos());
        }
    }

    fn number(&self) -> u64 {
        Arc::as_ptr(&self.target.layer) as u64
    }
}
