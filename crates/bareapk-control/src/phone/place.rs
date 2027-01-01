//! Where the phone is.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Phone;
use crate::{Failure, FailureKind};

pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    match &phone.place.route {
        Some(route) if route.points.is_none() => {
            let text = "device.place.route has no points. It must have two or more.";
            Err(Failure::new(FailureKind::InvalidRequest, text))
        }
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Provider {
    Gps,
    Network,
    Fused,
}

/// A point of a route.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutePoint {
    /// Degrees north.
    #[schemars(range(min = -90, max = 90))]
    pub latitude: f64,

    /// Degrees east.
    #[schemars(range(min = -180, max = 180))]
    pub longitude: f64,

    /// Meters above the sea.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude: Option<f64>,

    /// Time from the point before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub seconds: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Repeat {
    No,
    Again,
    Back,
}

/// A way that the phone goes. It begins at once, and `place` follows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Route {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 2))]
    pub points: Option<Vec<RoutePoint>>,

    /// Meters per second between points without `seconds`. Without it: 1.4, a person who walks.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub speed: Option<f64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
}

/// Where the phone is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Place {
    /// Degrees north.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -90, max = 90))]
    pub latitude: Option<f64>,

    /// Degrees east.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -180, max = 180))]
    pub longitude: Option<f64>,

    /// Meters above the sea.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub altitude: Option<f64>,

    /// Meters.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub accuracy: Option<f64>,

    /// Meters.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub vertical_accuracy: Option<f64>,

    /// Meters per second.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub speed: Option<f64>,

    /// Degrees from north.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 360))]
    pub bearing: Option<f64>,

    /// Without it: all three.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<Provider>>,

    /// Location is switched on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 60))]
    pub satellites: Option<u8>,

    /// A way that the phone goes. It begins at once, and `place` follows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
}
