//! The screen.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::is_absent;

/// The hole for the camera.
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

    /// The rate in use. Not above what the screen of the computer shows, the app sees the given number.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 240))]
    pub refresh_rate: Option<f64>,

    /// All rates, such as `[60, 120]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_rates: Option<Vec<f64>>,

    /// The hole for the camera.
    #[serde(skip_serializing_if = "is_absent")]
    pub cutout: Cutout,

    /// Pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_bar_height: Option<u64>,

    /// Pixels.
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
