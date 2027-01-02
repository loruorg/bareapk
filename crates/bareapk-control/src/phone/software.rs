//! Other apps, settings, language, time, web pages and files.

use std::borrow::Cow;
use std::collections::BTreeMap;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

use super::is_absent;

/// What `PackageManager` says of a feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Feature {
    /// The phone has it or not.
    Has(bool),
    /// The phone has this version of it.
    Version(i64),
}

impl JsonSchema for Feature {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Feature".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": ["boolean", "integer"] })
    }
}

/// Another app on the phone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct OtherApp {
    pub package: String,

    /// The label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_name: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_code: Option<u64>,

    /// Milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,

    /// Such as `com.android.vending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_system: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub target_sdk: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,

    /// Path of a picture on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// `Settings` by table. A value that another field makes is an error that names that field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Settings {
    #[serde(skip_serializing_if = "is_absent")]
    pub global: BTreeMap<String, String>,

    #[serde(skip_serializing_if = "is_absent")]
    pub secure: BTreeMap<String, String>,

    #[serde(skip_serializing_if = "is_absent")]
    pub system: BTreeMap<String, String>,
}

/// Language and time. `locale` and `time_zone` here and beside `device` at the same time are an error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Region {
    /// Such as `de-DE`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,

    /// Such as `Europe/Berlin`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_24_hour: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.5, max = 3))]
    pub font_scale: Option<f64>,
}

/// The clock of the phone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Clock {
    /// Added to the clock of the computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset_ms: Option<i64>,

    /// When the phone was switched on, in milliseconds since 1970 by its own clock. `uptime` and `elapsedRealtime` count from it.
    /// Without it: some time within the last nine days, which each phone keeps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
}

/// Web pages in apps. Without these fields all of it comes from `identity`, `build`, `screen`, `region`, `processor` and
/// `graphics`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Web {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,

    /// Version of the WebView, such as `128.0.6613.88`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_version: Option<String>,
}

/// A file of the phone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{"required": ["text"]}, {"required": ["file"]}, {"required": ["is_missing"]}]))]
pub struct File {
    /// Full path on the phone, such as `/sys/class/thermal/thermal_zone0/temp`.
    #[schemars(regex(pattern = r"^/"))]
    pub path: String,

    /// The content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,

    /// Path on this computer with the content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,

    /// The path is not there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_missing: Option<bool>,

    /// Such as `0444`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^0[0-7]{3}$"))]
    pub mode: Option<String>,

    /// Milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<u64>,
}
