//! Resources of the platform that the maker of a phone sets for its screen. Apps read the sizes of the bars by their names to
//! leave room for them.

use std::collections::HashMap;
use std::sync::OnceLock;

use bareapk_apk::res::{AssetManager, Value, kind};
use bareapk_vm::Env;

use crate::device::State;

/// The package of the platform.
const PLATFORM: u32 = 1;

/// Values by the number of their resource: on a screen that is higher than wide, and on another one.
#[derive(Default)]
struct Given(OnceLock<HashMap<u32, [Value; 2]>>);

fn pixels(length: i32) -> Value {
    // A dimension has its unit in the lowest four bits, and that of pixels is 0. The number begins at the ninth bit.
    Value { kind: kind::DIMENSION, data: (length as u32) << 8 }
}

/// What the screen decides, by the names of the resources. The rest stays as in the platform.
fn values(state: &State) -> Vec<(&'static str, &'static str, [Value; 2])> {
    let mut out = Vec::new();
    let screen = &state.screen;
    let mut lengths = |names: &[&'static str], [upright, sideways]: [i32; 2]| {
        out.extend(names.iter().map(|name| ("dimen", *name, [pixels(upright), pixels(sideways)])));
    };
    let (upright, sideways) = state.status_bar_heights();
    if screen.status_bar.is_some() || upright == 0 {
        lengths(&["status_bar_height"], [upright, sideways]);
        lengths(&["status_bar_height_portrait"], [upright; 2]);
        lengths(&["status_bar_height_landscape"], [sideways; 2]);
    }
    if upright == 0 {
        lengths(&["status_bar_height_default"], [0; 2]);
    }
    let below = state.navigation_bar_height();
    if screen.navigation_bar.is_some() || below == 0 {
        let names = [
            "navigation_bar_frame_height",
            "navigation_bar_frame_height_landscape",
            "navigation_bar_height",
            "navigation_bar_height_landscape",
            "navigation_bar_height_portrait",
            "navigation_bar_width",
        ];
        lengths(&names, [below; 2]);
    }
    if screen.corner_radius > 0 {
        let names = ["rounded_corner_radius", "rounded_corner_radius_top", "rounded_corner_radius_bottom"];
        lengths(&names, [screen.corner_radius; 2]);
    }
    if screen.navigation_bar.is_some() && below > 0 {
        let shown = Value { kind: kind::INT_BOOLEAN, data: u32::MAX };
        out.push(("bool", "config_showNavigationBar", [shown; 2]));
        // Two or more buttons, or only swipes.
        let mode = if state.has_buttons() { 0 } else { 2 };
        out.push(("integer", "config_navBarInteractionMode", [Value { kind: kind::INT_DEC, data: mode }; 2]));
    }
    out
}

/// The value that the screen gives to a resource of the platform.
pub(super) fn value(env: &Env, assets: &AssetManager, id: u32) -> Option<Value> {
    if id >> 24 != PLATFORM {
        return None;
    }
    let all = env.vm().extension::<Given>();
    let all = all.0.get_or_init(|| {
        let Some(session) = crate::session::of(env.vm()) else { return HashMap::new() };
        let values = values(&session.device.state());
        values.into_iter().filter_map(|(kind, name, v)| Some((assets.find(name, kind, "android")?, v))).collect()
    });
    // `Configuration.ORIENTATION_LANDSCAPE`.
    let is_wide = assets.config().orientation == 2;
    all.get(&id).map(|[upright, sideways]| if is_wide { *sideways } else { *upright })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bareapk_control::SessionOptions;

    use super::*;
    use crate::device::{Device, screen::Screen};

    fn of(screen: Screen, system_bars: bool) -> HashMap<&'static str, [u32; 2]> {
        let options = SessionOptions { system_bars, ..SessionOptions::new("", "", "") };
        let state = Device::new(&options, 34).change(|state| state.screen = Arc::new(screen));
        values(&state).into_iter().map(|(_, name, v)| (name, v.map(|v| v.data))).collect()
    }

    #[test]
    fn a_screen_without_bars_has_no_room_for_them() {
        let all = of(Screen::default(), false);
        assert_eq!(all.len(), 10);
        assert!(all.values().all(|v| *v == [0, 0]));
        // With the usual bars, the platform knows their sizes.
        assert!(of(Screen::default(), true).is_empty());
    }

    #[test]
    fn a_phone_has_sizes_of_its_own() {
        let screen = Screen {
            status_bar: Some(118),
            navigation_bar: Some(63),
            corner_radius: 102,
            ..Screen::default()
        };
        let all = of(screen, false);
        assert_eq!(all["status_bar_height"], [118 << 8, 74 << 8]);
        assert_eq!(all["status_bar_height_landscape"], [74 << 8; 2]);
        assert_eq!((all["navigation_bar_height"], all["rounded_corner_radius"]), ([63 << 8; 2], [102 << 8; 2]));
        assert_eq!(all["config_navBarInteractionMode"], [2, 2]);
        assert!(!all.contains_key("status_bar_height_default"));
    }
}
