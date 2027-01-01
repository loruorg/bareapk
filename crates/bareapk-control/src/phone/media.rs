//! Codecs and sound.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::is_absent;

/// A codec.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Codec {
    /// Such as `c2.qti.avc.decoder`.
    pub name: String,

    /// Such as `video/avc`.
    #[schemars(length(min = 1))]
    pub types: Vec<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_encoder: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_hardware: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub max_width: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub max_height: Option<u64>,
}

/// Steps of each stream.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Volumes {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 25))]
    pub music: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 15))]
    pub ring: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 15))]
    pub alarm: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 15))]
    pub notification: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 15))]
    pub voice_call: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 15))]
    pub system: Option<u8>,
}

/// Sound.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Audio {
    /// `PROPERTY_OUTPUT_SAMPLE_RATE`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 8000, max = 192000))]
    pub sample_rate: Option<u32>,

    /// `PROPERTY_OUTPUT_FRAMES_PER_BUFFER`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 16, max = 8192))]
    pub frames_per_buffer: Option<u32>,

    /// Feature `android.hardware.audio.low_latency`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_low_latency: Option<bool>,

    /// Feature `android.hardware.audio.pro`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_pro: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_headset_plugged: Option<bool>,

    /// Steps of each stream.
    #[serde(skip_serializing_if = "is_absent")]
    pub volumes: Volumes,
}
