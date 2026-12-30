//! `libcamera2ndk` of a device without cameras.

use bareapk_native::Thread;

use super::misc::manager;
use super::{Answer, Guest, Library};

/// `ACAMERA_ERROR_INVALID_PARAMETER`: there is no camera with this name.
const NO_CAMERA: u64 = -10_001i64 as u64;

/// Gives an empty `ACameraIdList`, which has the number of names and the place where they are.
fn list(g: &Guest, t: &mut Thread) -> Answer {
    let nobody = manager(g, t)?;
    let written = t.write_address(t.argument(1), nobody);
    Ok(if written.is_ok() { 0 } else { NO_CAMERA })
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ACameraManager_create", manager),
        ("ACameraManager_delete", |_, _| Ok(0)),
        ("ACameraManager_getCameraIdList", list),
        ("ACameraManager_deleteCameraIdList", |_, _| Ok(0)),
        // No camera comes or goes.
        ("ACameraManager_registerAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_unregisterAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_registerExtendedAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_unregisterExtendedAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_getCameraCharacteristics", |_, _| Ok(NO_CAMERA)),
        ("ACameraManager_openCamera", |_, _| Ok(NO_CAMERA)),
    ])
}
