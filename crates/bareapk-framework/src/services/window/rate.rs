//! The rate of the screen that windows ask for, on a phone that has more than one.

use bareapk_vm::{Env, Thrown};

use super::Windows;
use crate::device::screen::{rates, wanted};
use crate::services::display;

impl Windows {
    /// Gives the screen of a phone the rate that the highest window with a wish wants, or its usual one. Without a phone the
    /// computer decides.
    pub fn follow_rate(&self, env: &Env) -> Result<(), Thrown> {
        let state = self.session.device.state();
        let Some(usual) = state.phone.screen.refresh_rate else { return Ok(()) };
        let rates = rates(&state.phone.screen, usual as f32);
        let mut rate = None;
        if rates.len() > 1 {
            let all: Vec<_> = {
                let list = self.list.lock();
                list.iter().rev().filter(|w| w.visible).map(|w| w.params.clone()).collect()
            };
            for params in all {
                let params = params.get(env);
                let mode = env.field(params, "preferredDisplayModeId")?;
                let asked = env.field(params, "preferredRefreshRate")?;
                rate = rate.or(wanted(&rates, mode, asked));
            }
        }
        let rate = rate.unwrap_or(usual as f32);
        if rate == state.display.refresh_rate {
            return Ok(());
        }
        self.session.device.change(|state| state.display.refresh_rate = rate);
        display::changed(env)
    }
}
