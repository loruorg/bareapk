//! The name of a configuration, as the folders in `res/` have it.

use std::fmt;

use super::{
    Config, HDR, KEYS_HIDDEN, LAYOUT_DIRECTION, NAVIGATION_HIDDEN, SCREEN_LONG, SCREEN_ROUND, SCREEN_SIZE,
    UI_NIGHT, UI_TYPE, WIDE_COLOR, density,
};

/// The name of a value in a list, or its number when the list does not have it. Zero gives nothing.
fn pick(value: u8, names: &[&str], other: &str) -> Option<String> {
    match value {
        0 => None,
        n => Some(
            names
                .get(usize::from(n) - 1)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("{other}={n}"), |name| (*name).to_owned()),
        ),
    }
}

fn density_name(value: u16) -> Option<String> {
    let name = match value {
        density::DEFAULT => return None,
        120 => "ldpi",
        160 => "mdpi",
        213 => "tvdpi",
        240 => "hdpi",
        320 => "xhdpi",
        480 => "xxhdpi",
        640 => "xxxhdpi",
        density::NONE => "nodpi",
        density::ANY => "anydpi",
        other => return Some(format!("{other}dpi")),
    };
    Some(name.to_owned())
}

/// Qualifiers with `-` between them. Empty for the default configuration.
impl fmt::Display for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let number =
            |value: u16, before: &str, after: &str| (value != 0).then(|| format!("{before}{value}{after}"));
        let bits = |value: u8, mask: u8| (value & mask) >> mask.trailing_zeros();
        let version = match (self.sdk, self.minor) {
            (0, 0) => None,
            (sdk, 0) => Some(format!("v{sdk}")),
            (sdk, minor) => Some(format!("v{sdk}.{minor}")),
        };
        let size = (self.screen_width, self.screen_height);
        let parts = [
            number(self.mcc, "mcc", ""),
            number(self.mnc, "mnc", ""),
            self.locale_folder(),
            pick(self.grammatical_gender, &["neuter", "feminine", "masculine"], "gender"),
            pick(bits(self.screen_layout, LAYOUT_DIRECTION), &["ldltr", "ldrtl"], "layoutDir"),
            number(self.smallest_width_dp, "sw", "dp"),
            number(self.width_dp, "w", "dp"),
            number(self.height_dp, "h", "dp"),
            pick(
                bits(self.screen_layout, SCREEN_SIZE),
                &["small", "normal", "large", "xlarge"],
                "screenLayoutSize",
            ),
            pick(bits(self.screen_layout, SCREEN_LONG), &["notlong", "long"], "screenLayoutLong"),
            pick(bits(self.screen_layout2, SCREEN_ROUND), &["notround", "round"], "screenRound"),
            pick(bits(self.color_mode, WIDE_COLOR), &["nowidecg", "widecg"], "wideColorGamut"),
            pick(bits(self.color_mode, HDR), &["lowdr", "highdr"], "hdr"),
            pick(self.orientation, &["port", "land", "square"], "orientation"),
            pick(
                bits(self.ui_mode, UI_TYPE),
                &["", "desk", "car", "television", "appliance", "watch", "vrheadset"],
                "uiModeType",
            ),
            pick(bits(self.ui_mode, UI_NIGHT), &["notnight", "night"], "uiModeNight"),
            density_name(self.density),
            pick(self.touchscreen, &["notouch", "stylus", "finger"], "touchscreen"),
            pick(
                bits(self.input_flags, KEYS_HIDDEN),
                &["keysexposed", "keyshidden", "keyssoft"],
                "keysHidden",
            ),
            pick(self.keyboard, &["nokeys", "qwerty", "12key"], "keyboard"),
            pick(
                bits(self.input_flags, NAVIGATION_HIDDEN),
                &["navexposed", "navhidden"],
                "inputFlagsNavHidden",
            ),
            pick(self.navigation, &["nonav", "dpad", "trackball", "wheel"], "navigation"),
            (size != (0, 0)).then(|| format!("{}x{}", size.0, size.1)),
            version,
        ];
        f.write_str(&parts.into_iter().flatten().collect::<Vec<_>>().join("-"))
    }
}
