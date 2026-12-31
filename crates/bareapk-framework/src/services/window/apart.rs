//! Windows on displays that the app has made. They go to a surface of the app, so nobody touches them on the screen.

use bareapk_vm::{Env, Thrown};

use super::{Window, Windows};
use crate::device::State;
use crate::screen::Shown;
use crate::services::display;

impl Windows {
    /// The size and the bars that count for windows of a display.
    pub(super) fn state_on(&self, env: &Env, display: i32) -> State {
        let known = display::state_of(env.vm(), &self.session, display);
        known.unwrap_or_else(|| self.session.device.state())
    }

    /// Gives each display the pictures of its windows.
    pub(super) fn show_apart(&self, env: &Env) {
        let show = |w: &Window| {
            let dim = if w.style.dims() { w.style.dim } else { 0.0 };
            (w.display, Shown { layer: w.layer.clone(), dim })
        };
        let shown: Vec<_> = self.apart.lock().iter().filter(|w| w.visible).map(show).collect();
        display::show(env.vm(), &shown);
    }

    /// A display has another size. Its windows get their new place and draw again.
    pub fn display_changed(&self, env: &Env, display: i32) -> Result<(), Thrown> {
        self.tell_change(env, |w| w.display == display)
    }
}
