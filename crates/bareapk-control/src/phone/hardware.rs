//! Processor, memory and storage.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Abi {
    #[serde(rename = "arm64-v8a")]
    Arm64,
    #[serde(rename = "armeabi-v7a")]
    Arm,
    #[serde(rename = "x86_64")]
    X64,
    #[serde(rename = "x86")]
    X86,
}

impl Abi {
    /// Its name in Android.
    pub fn name(self) -> &'static str {
        match self {
            Self::Arm64 => "arm64-v8a",
            Self::Arm => "armeabi-v7a",
            Self::X64 => "x86_64",
            Self::X86 => "x86",
        }
    }
}

/// A core.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Core {
    /// Such as `0x41`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementer: Option<String>,

    /// Such as `0xd81`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,

    /// Such as `0x0`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_khz: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_khz: Option<u64>,
}

/// The processor that apps see.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Processor {
    /// Processor types in the order of the phone. They also decide which libraries of an app run. On a computer with an Intel or
    /// AMD processor the code for Arm is translated.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub abis: Option<Vec<Abi>>,

    /// The line `Hardware` of `/proc/cpuinfo`. Without it the line is absent, as on newer phones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,

    /// One entry for each core, in order. `/proc/cpuinfo`, `/sys/devices/system/cpu` and `Runtime.availableProcessors()` follow
    /// it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 16))]
    pub cores: Option<Vec<Core>>,

    /// Names of `Features` in `/proc/cpuinfo`. `getauxval` follows them. Only those that BareAPK can run. Others are an error
    /// that names them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
}

/// Working memory and storage.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Memory {
    /// `MemTotal` and `ActivityManager.MemoryInfo.totalMem`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 536870912))]
    pub total_bytes: Option<u64>,

    /// What is free at rest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_bytes: Option<u64>,

    /// `ActivityManager.isLowRamDevice()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_low_ram: Option<bool>,

    /// `getMemoryClass()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 32))]
    pub heap_growth_limit_mb: Option<u64>,

    /// `getLargeMemoryClass()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 32))]
    pub heap_size_mb: Option<u64>,

    /// Size of `/data`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage_total_bytes: Option<u64>,

    /// Free space of `/data`. The app can still write only what the computer has room for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage_free_bytes: Option<u64>,
}
