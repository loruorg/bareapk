//! `libcamera2ndk` of a device without cameras.

use bareapk_native::{Thread, user};

use super::{Answer, Guest, Library};

/// `ACAMERA_ERROR_INVALID_PARAMETER`: there is no camera with this name.
const NO_CAMERA: u64 = -10_001i64 as u64;

/// Something to point at for a manager without any state.
static MANAGER: [u64; 2] = [0; 2];
/// `ACameraIdList`: the number of names, and where they are.
static NOBODY: [u64; 2] = [0; 2];

fn list(_: &Guest, t: &mut Thread) -> Answer {
    let written = user::write(t.argument(1), NOBODY.as_ptr() as u64);
    Ok(if written.is_ok() { 0 } else { NO_CAMERA })
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ACameraManager_create", |_, _| Ok(MANAGER.as_ptr() as u64)),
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
