//! Puts the pictures of the app into the window. This happens on the thread that has drawn them, so nothing waits for the
//! thread of the window and no picture is copied more often than its host needs.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(not(target_os = "macos"), test))]
mod pixels;
#[cfg(not(any(target_os = "macos", windows)))]
mod unix;
#[cfg(windows)]
mod windows;

use std::sync::{Mutex, MutexGuard, PoisonError};

use bareapk_control::FrameView;
use winit::window::Window;

use super::view::{Place, View};

/// The inside of a host window.
trait Surface: Send {
    /// Shows a picture at a place of a window with this size.
    fn show(&mut self, frame: &FrameView<'_>, place: Place, window: (u32, u32)) -> Result<(), String>;

    /// The window has another size, and the last picture has a new place in it. True when the host needs the picture
    /// again for that.
    fn moved(&mut self, place: Place, window: (u32, u32), scale: f64) -> bool {
        let _ = (place, window, scale);
        true
    }
}

/// The window as the drawing threads see it.
pub struct Screen {
    state: Mutex<State>,
}

struct State {
    view: View,
    surface: Option<Box<dyn Surface>>,
    shown: bool,
}

impl Screen {
    pub fn new(view: View) -> Self {
        Self { state: Mutex::new(State { view, surface: None, shown: false }) }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> View {
        self.state().view
    }

    /// Takes a window. Pictures from before are lost, so the app has to give the present one again.
    pub fn open(&self, window: &std::sync::Arc<Window>) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        let surface = mac::Layer::new(window)?;
        #[cfg(windows)]
        let surface = windows::Device::new(window)?;
        #[cfg(not(any(target_os = "macos", windows)))]
        let surface = unix::Buffer::new(window)?;
        self.state().surface = Some(Box::new(surface));
        Ok(())
    }

    /// The window goes away.
    pub fn close(&self) {
        self.state().surface = None;
    }

    /// Changes the view. True when the app has to give its picture again.
    pub fn change(&self, change: impl FnOnce(&mut View)) -> bool {
        let mut state = self.state();
        change(&mut state.view);
        let view = state.view;
        let shown = state.shown;
        state.surface.as_mut().is_some_and(|s| s.moved(view.place(), view.window, view.scale)) && shown
    }

    /// Shows a picture. True for the first one of the window.
    pub fn show(&self, frame: &FrameView<'_>) -> Result<bool, String> {
        if !frame.is_complete() {
            return Err("the picture has fewer bytes than its size says".into());
        }
        let mut state = self.state();
        state.view.screen = (frame.width, frame.height);
        let view = state.view;
        let Some(surface) = &mut state.surface else { return Ok(false) };
        if view.window.0 == 0 || view.window.1 == 0 {
            return Ok(false);
        }
        surface.show(frame, view.place(), view.window)?;
        Ok(!std::mem::replace(&mut state.shown, true))
    }
}
