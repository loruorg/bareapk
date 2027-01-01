//! The graphics card.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::is_absent;

/// The Vulkan device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Vulkan {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<u64>,

    /// Such as `1.3.128`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
}

/// What the graphics card says about itself. The same strings are in `EGL`, `dumpsys SurfaceFlinger` and WebGL.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Graphics {
    /// `GL_VENDOR`, such as `ARM`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,

    /// `GL_RENDERER`, such as `Mali-G715`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renderer: Option<String>,

    /// `GL_VERSION`. It begins with `OpenGL ES 3.2`, `3.1` or `3.0`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,

    /// `EGL_VENDOR`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egl_vendor: Option<String>,

    /// `EGL_VERSION`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egl_version: Option<String>,

    /// `GL_EXTENSIONS`. The app sees those that BareAPK can do. `get_device` lists the others in `not_supported`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,

    /// `EGL_EXTENSIONS`, in the same way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egl_extensions: Option<Vec<String>>,

    /// Limits by their name, such as `GL_MAX_TEXTURE_SIZE`. The app sees the best that BareAPK can do when a limit is
    /// better than that, and `not_supported` names it.
    #[serde(skip_serializing_if = "is_absent")]
    pub limits: BTreeMap<String, i64>,

    /// The Vulkan device.
    #[serde(skip_serializing_if = "is_absent")]
    pub vulkan: Vulkan,
}
