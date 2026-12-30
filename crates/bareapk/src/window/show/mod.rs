//! Puts the pictures of the app into the window. This happens on the thread that has drawn them, so nothing waits for the
//! thread of the window and no picture is copied more often than its host needs.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(not(target_os = "macos"), test))]
mod pixels;
#[cfg(any(not(target_os = "macos"), test))]
mod strips;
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

    /// Nothing has changed for a while. Memory that only makes the next picture faster can go.
    fn rest(&mut self) {}

    /// The window has another size, and the last picture has a new place in it. True when the host needs the picture
    /// again for that.
    fn moved(&mut self, place: Place, window: (u32, u32), scale: f64) -> bool {
        let _ = (place, window, scale);
        true
    }
}

/// What a picture is for the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The first one, with which the window can appear.
    First,
    /// The first one after a rest.
    Again,
    Next,
}

/// The window as the drawing threads see it.
pub struct Screen {
    state: Mutex<State>,
}

struct State {
    view: View,
    surface: Option<Box<dyn Surface>>,
    /// The number of pictures.
    shown: u64,
    rests: bool,
}

impl Screen {
    pub fn new(view: View) -> Self {
        Self { state: Mutex::new(State { view, surface: None, shown: 0, rests: true }) }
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
        let surface = Box::new(mac::Layer::new(window)?);
        #[cfg(windows)]
        let surface = Box::new(windows::Device::new(window)?);
        #[cfg(not(any(target_os = "macos", windows)))]
        let surface = unix::open(window)?;
        self.state().surface = Some(surface);
        Ok(())
    }

    /// Gives up memory that a window without changes does not need.
    pub fn rest(&self) {
        let mut state = self.state();
        state.rests = true;
        if let Some(surface) = &mut state.surface {
            surface.rest();
        }
    }

    /// How many pictures the window has shown. It says whether something changes.
    pub fn count(&self) -> u64 {
        self.state().shown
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
        let shown = state.shown > 0;
        state.surface.as_mut().is_some_and(|s| s.moved(view.place(), view.window, view.scale)) && shown
    }

    /// Shows a picture. None when there is no window that can show it.
    pub fn show(&self, frame: &FrameView<'_>) -> Result<Option<Step>, String> {
        if !frame.is_complete() {
            return Err("the picture has fewer bytes than its size says".into());
        }
        let mut state = self.state();
        state.view.screen = (frame.width, frame.height);
        let view = state.view;
        let Some(surface) = &mut state.surface else { return Ok(None) };
        if view.window.0 == 0 || view.window.1 == 0 {
            return Ok(None);
        }
        surface.show(frame, view.place(), view.window)?;
        state.shown += 1;
        let rested = std::mem::take(&mut state.rests);
        Ok(Some(match state.shown {
            1 => Step::First,
            _ if rested => Step::Again,
            _ => Step::Next,
        }))
    }
}
