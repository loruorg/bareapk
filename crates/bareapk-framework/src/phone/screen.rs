//! The screen. What reaches the app is in `device`, `services/display` and `services/window`.

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_control::phone::Change;
use bareapk_vm::{Env, Thrown, Vm};

use super::Part;
use crate::device::screen::rates;
use crate::services::provider::settings;
use crate::services::{display, window};
use crate::session::Session;

pub(super) const SCREEN: Part = Part { works: &["screen"], fill, heard, announce, ..Part::new("screen") };

fn fill(vm: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let (state, screen) = (session.device.state(), &mut phone.screen);
    screen.width.get_or_insert(state.display.width);
    screen.height.get_or_insert(state.display.height);
    screen.density.get_or_insert(state.display.density);
    let density = f64::from(state.display.density);
    let (across, down) = (screen.x_dpi.or(screen.y_dpi), screen.y_dpi.or(screen.x_dpi));
    (screen.x_dpi, screen.y_dpi) = (across.or(Some(density)), down.or(Some(density)));
    // A window can have asked for another one than the usual.
    let rate = state.display.refresh_rate;
    screen.refresh_rate = Some(rate.into());
    if screen.refresh_rates.is_none() {
        screen.refresh_rates = Some(rates(&state.phone.screen, rate).into_iter().map(f64::from).collect());
    }
    screen.status_bar_height = Some(state.status_bar_heights().0 as u64);
    screen.navigation_bar_height = Some(state.navigation_bar_height() as u64);
    screen.corner_radius.get_or_insert(0);
    screen.hdr.get_or_insert_default();
    screen.is_wide_color.get_or_insert(false);
    let Some(settings) = settings::of(vm) else { return };
    let number = |name: &str| settings.get("system", name).and_then(|text| text.parse().ok());
    screen.brightness =
        number("screen_brightness").and_then(|v: u64| u8::try_from(v).ok()).or(screen.brightness);
    screen.is_on_timeout_ms = number("screen_off_timeout").or(screen.is_on_timeout_ms);
}

fn heard(env: &Env, change: &Change) -> Result<(), Thrown> {
    if change.has("screen.refresh_rate") { window::windows(env).follow_rate(env) } else { Ok(()) }
}

fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    if change.has("screen.brightness") { display::brightness_changed(env) } else { Ok(()) }
}
