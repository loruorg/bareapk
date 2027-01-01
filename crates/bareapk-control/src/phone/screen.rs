//! The screen.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::is_absent;
use crate::{Failure, FailureKind, SessionOptions};

/// The hole for the camera: the rectangle around it, in pixels of the phone held upright. With `top` alone, or with 0 for the other
/// sides, it is a hole of this height in the middle of the upper edge.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Cutout {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Hdr {
    DolbyVision,
    Hdr10,
    Hlg,
    Hdr10Plus,
}

/// The screen. With `width`, the app keeps this screen in each window, and its picture is scaled. `width`, `height` and `density`
/// here and beside `device` at the same time are an error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Screen {
    /// Pixels when the phone is held upright.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 120, max = 8192))]
    pub width: Option<u32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 120, max = 8192))]
    pub height: Option<u32>,

    /// Dots per inch in steps of Android, such as 420.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 72, max = 1000))]
    pub density: Option<u32>,

    /// Real dots per inch.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 50, max = 1200))]
    pub x_dpi: Option<f64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 50, max = 1200))]
    pub y_dpi: Option<f64>,

    /// The rate in use. The app sees this number, also when the screen of the computer has another one. It must be one of
    /// `refresh_rates`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 240))]
    pub refresh_rate: Option<f64>,

    /// All rates, such as `[60, 120]`. They need `refresh_rate`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_rates: Option<Vec<f64>>,

    /// The hole for the camera: the rectangle around it, in pixels of the phone held upright. With `top` alone, or with 0 for the
    /// other sides, it is a hole of this height in the middle of the upper edge.
    #[serde(skip_serializing_if = "is_absent")]
    pub cutout: Cutout,

    /// Pixels, with the hole for the camera. A height shows the bar, also without `system_bars`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_bar_height: Option<u64>,

    /// Pixels. A height shows the bar, also without `system_bars`. With less than 40 dp it has no buttons, as on a phone that is
    /// used with swipes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigation_bar_height: Option<u64>,

    /// Pixels, the same for all four.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner_radius: Option<u64>,

    /// Types of HDR that the screen shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr: Option<Vec<Hdr>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_wide_color: Option<bool>,

    /// 0 to 255.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 255))]
    pub brightness: Option<u8>,

    /// `screen_off_timeout`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on_timeout_ms: Option<u64>,
}

impl Hdr {
    /// `Display.HdrCapabilities.HDR_TYPE_*`.
    pub fn number(self) -> i32 {
        match self {
            Self::DolbyVision => 1,
            Self::Hdr10 => 2,
            Self::Hlg => 3,
            Self::Hdr10Plus => 4,
        }
    }
}

fn refuse(text: String) -> Result<(), Failure> {
    Err(Failure::new(FailureKind::InvalidRequest, text))
}

impl Cutout {
    /// How high the hole is, if only that is known.
    fn height_alone(&self) -> Option<u64> {
        let is_nothing = |side: Option<u64>| side.unwrap_or(0) == 0;
        let Self { left, top, right, bottom } = *self;
        top.filter(|_| [left, right, bottom].into_iter().all(is_nothing))
    }
}

impl Screen {
    /// Left, top, right and bottom of the rectangle around the camera, in pixels of the phone held upright.
    pub fn hole(&self) -> Option<(i32, i32, i32, i32)> {
        let Cutout { left, top, right, bottom } = self.cutout;
        let small = |v: Option<u64>| i32::try_from(v?).ok();
        if let Some(height) = small(self.cutout.height_alone()) {
            let left = (i32::try_from(self.width?).ok()? - height) / 2;
            return (height > 0).then_some((left, 0, left + height, height));
        }
        Some((small(left)?, small(top)?, small(right)?, small(bottom)?))
    }

    /// Whether the app keeps a screen of its own in a window of any size.
    pub fn is_fixed(&self) -> bool {
        self.width.or(self.height).or(self.density).is_some()
    }

    /// What is right alone and does not fit together.
    pub(super) fn check(&self) -> Result<(), Failure> {
        const OWN: &str = "device.screen";
        let alone = self.cutout.height_alone();
        match (alone, self.width.map(u64::from)) {
            (Some(1..), None) => {
                return refuse(format!(
                    "{OWN}.width is missing. A cutout that has only `top` is in the middle of it."
                ));
            }
            (Some(top), Some(width)) if top > width => {
                return refuse(format!(
                    "{OWN}.cutout.top is {top}. It must not be over {OWN}.width, which is {width}."
                ));
            }
            _ => {}
        }
        let Cutout { left, top, right, bottom } =
            if alone.is_some() { Cutout::default() } else { self.cutout.clone() };
        let sides = [("left", left), ("top", top), ("right", right), ("bottom", bottom)];
        if sides.iter().any(|(_, side)| side.is_some())
            && let Some((name, _)) = sides.iter().find(|(_, side)| side.is_none())
        {
            return refuse(format!(
                "{OWN}.cutout.{name} is missing. A cutout needs all four sides of its rectangle."
            ));
        }
        for ((first, from), (last, to), (length, all)) in
            [(sides[0], sides[2], ("width", self.width)), (sides[1], sides[3], ("height", self.height))]
        {
            let (Some(from), Some(to)) = (from, to) else { continue };
            if from >= to {
                return refuse(format!(
                    "{OWN}.cutout.{last} is {to}. It must be over {OWN}.cutout.{first}, which is {from}."
                ));
            }
            if let Some(all) = all.filter(|all| to > u64::from(*all)) {
                return refuse(format!(
                    "{OWN}.cutout.{last} is {to}. It must not be over {OWN}.{length}, which is {all}."
                ));
            }
        }
        if let Some(rates) = &self.refresh_rates {
            if let Some((at, rate)) =
                rates.iter().enumerate().find(|(_, rate)| !(1.0..=240.0).contains(*rate))
            {
                return refuse(format!("{OWN}.refresh_rates[{at}] is {rate}. It must be 1 to 240."));
            }
            match self.refresh_rate {
                Some(rate) if rates.contains(&rate) => {}
                Some(rate) => {
                    return refuse(format!(
                        "{OWN}.refresh_rate is {rate}. {OWN}.refresh_rates must have it."
                    ));
                }
                None => {
                    return refuse(format!(
                        "{OWN}.refresh_rate is missing. It is the one of refresh_rates that is in use."
                    ));
                }
            }
        }
        let Some(height) = self.height.map(u64::from) else { return Ok(()) };
        for (name, value) in [
            ("status_bar_height", self.status_bar_height),
            ("navigation_bar_height", self.navigation_bar_height),
            ("corner_radius", self.corner_radius),
        ] {
            if let Some(value) = value.filter(|value| *value > height / 4) {
                let most = height / 4;
                return refuse(format!(
                    "{OWN}.{name} is {value}. It must not be over {most}, a quarter of the height."
                ));
            }
        }
        Ok(())
    }
}

impl SessionOptions {
    /// Gives the session the screen of its phone, as far as that says something.
    pub fn take_screen(&mut self) {
        let Some(screen) = self.device.as_ref().map(|phone| &phone.screen) else { return };
        let display = &mut self.display;
        display.width = screen.width.unwrap_or(display.width);
        display.height = screen.height.unwrap_or(display.height);
        display.density = screen.density.unwrap_or(display.density);
        display.refresh_rate = screen.refresh_rate.map_or(display.refresh_rate, |rate| rate as f32);
        self.fixed_screen |= screen.is_fixed();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::{Phone, SessionOptions};

    fn refusal(screen: Value) -> String {
        Phone::read(&json!({ "screen": screen })).unwrap_err().message
    }

    #[test]
    fn a_screen_fits_together() {
        for (screen, message) in [
            (
                json!({ "cutout": { "left": 1, "top": 0, "bottom": 9 } }),
                "device.screen.cutout.right is missing. A cutout needs all four sides of its rectangle.",
            ),
            (
                json!({ "cutout": { "left": 9, "top": 0, "right": 9, "bottom": 9 } }),
                "device.screen.cutout.right is 9. It must be over device.screen.cutout.left, which is 9.",
            ),
            (
                json!({ "width": 1080, "cutout": { "left": 1000, "top": 0, "right": 1081, "bottom": 9 } }),
                "device.screen.cutout.right is 1081. It must not be over device.screen.width, which is 1080.",
            ),
            (
                json!({ "cutout": { "top": 90 } }),
                "device.screen.width is missing. A cutout that has only `top` is in the middle of it.",
            ),
            (
                json!({ "width": 320, "cutout": { "top": 330 } }),
                "device.screen.cutout.top is 330. It must not be over device.screen.width, which is 320.",
            ),
            (
                json!({ "refresh_rate": 60, "refresh_rates": [60, 0] }),
                "device.screen.refresh_rates[1] is 0. It must be 1 to 240.",
            ),
            (
                json!({ "refresh_rate": 90, "refresh_rates": [60, 120] }),
                "device.screen.refresh_rate is 90. device.screen.refresh_rates must have it.",
            ),
            (
                json!({ "refresh_rates": [60, 120] }),
                "device.screen.refresh_rate is missing. It is the one of refresh_rates that is in use.",
            ),
            (
                json!({ "height": 2400, "status_bar_height": 700 }),
                "device.screen.status_bar_height is 700. It must not be over 600, a quarter of the height.",
            ),
        ] {
            assert_eq!(refusal(screen), message);
        }
    }

    #[test]
    fn a_hole_is_a_rectangle_or_in_the_middle() {
        let hole = |cutout: Value| {
            Phone::read(&json!({ "screen": { "width": 1080, "cutout": cutout } })).unwrap().screen.hole()
        };
        let rectangle = json!({ "left": 489, "top": 0, "right": 591, "bottom": 118 });
        assert_eq!(hole(rectangle), Some((489, 0, 591, 118)));
        let middle = Some((474, 0, 606, 132));
        assert_eq!(hole(json!({ "top": 132 })), middle);
        assert_eq!(hole(json!({ "left": 0, "top": 132, "right": 0, "bottom": 0 })), middle);
        assert_eq!(hole(json!({ "left": 0, "top": 0, "right": 0, "bottom": 0 })), None);
        assert_eq!(hole(json!({})), None);
    }

    #[test]
    fn a_session_has_the_screen_of_its_phone() {
        let with = |screen: Value| {
            let phone = Phone::read(&json!({ "screen": screen })).unwrap();
            let mut options =
                SessionOptions { device: Some(Box::new(phone)), ..SessionOptions::new("", "", "") };
            options.take_screen();
            let display = options.display;
            (display.width, display.height, display.density, display.refresh_rate, options.fixed_screen)
        };
        assert_eq!(
            with(json!({ "width": 1440, "height": 3120, "density": 560, "refresh_rate": 120 })),
            (1440, 3120, 560, 120.0, true)
        );
        assert_eq!(with(json!({ "brightness": 9 })), (1080, 2400, 420, 60.0, false));
    }
}
