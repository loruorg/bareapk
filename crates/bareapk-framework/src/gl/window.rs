//! Surfaces of the app as windows of EGL.

use std::sync::Arc;

use bareapk_gl::egl::{Clock, Frame, Window};
use bareapk_os::Os;

use crate::natives::view::surface::Target;
use crate::session::Session;

type Size = Box<dyn Fn() -> (i32, i32) + Send + Sync>;

/// A surface that OpenGL draws into.
pub(super) struct SurfaceWindow {
    target: Target,
    /// The size of the pictures, if the app can choose another one than that of the surface.
    size: Option<Size>,
    os: Arc<Os>,
    /// Nanoseconds from one picture of the screen to the next.
    period: i64,
}

impl SurfaceWindow {
    pub fn new(target: Target, session: &Session) -> Self {
        let period = (1e9 / f64::from(session.device.rate().max(1.0))) as i64;
        Self { target, size: None, os: session.os.clone(), period }
    }

    /// A window of machine code can have pictures of another size than its surface.
    #[cfg(feature = "code")]
    pub fn with_size(self, size: impl Fn() -> (i32, i32) + Send + Sync + 'static) -> Self {
        Self { size: Some(Box::new(size)), ..self }
    }
}

impl Window for SurfaceWindow {
    fn size(&self) -> (u32, u32) {
        let (width, height) = self.size.as_ref().map_or_else(|| self.target.size(), |size| size());
        (width.max(0) as u32, height.max(0) as u32)
    }

    fn set_format(&self, _visual: i32) {}

    fn show(&self, frame: Frame, time: Option<i64>, paced: bool) {
        self.target.in_line(&self.os, paced, || self.target.at(time).present_drawn(frame));
        if paced {
            self.target.wait_for_buffer(&self.os);
        }
    }

    fn clock(&self) -> Option<Clock> {
        Some(Clock { now: self.os.monotonic_nanos(), period: self.period })
    }

    fn number(&self) -> u64 {
        Arc::as_ptr(&self.target.layer) as u64
    }

    fn is_large(&self) -> bool {
        self.target.fills_window()
    }
}
