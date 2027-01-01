//! The rate of the screen that windows ask for, on a phone that has more than one.

use bareapk_vm::{Env, Thrown};

use super::Windows;
use crate::services::display;

impl Windows {
    /// Gives the screen the rate that the highest window with a wish wants, or its usual one. Without other rates nobody can
    /// want one.
    pub(super) fn follow_rate(&self, env: &Env) -> Result<(), Thrown> {
        let state = self.session.device.state();
        let Some(usual) = state.screen.rate.filter(|_| state.screen.rates.len() > 1) else { return Ok(()) };
        let all: Vec<_> = {
            let list = self.list.lock();
            list.iter().rev().filter(|w| w.visible).map(|w| w.params.clone()).collect()
        };
        let mut wanted = None;
        for params in all {
            let params = params.get(env);
            let mode = env.field(params, "preferredDisplayModeId")?;
            let rate = env.field(params, "preferredRefreshRate")?;
            wanted = wanted.or(state.screen.wanted_rate(mode, rate));
        }
        let rate = wanted.unwrap_or(usual);
        if rate == state.display.refresh_rate {
            return Ok(());
        }
        self.session.device.change(|state| state.display.refresh_rate = rate);
        display::changed(env)
    }
}
