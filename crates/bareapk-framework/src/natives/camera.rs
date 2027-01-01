//! Cameras: this device has none.

use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::raw::nothing;

/// `-EACCES`: no camera lets the app in.
const REFUSED: i32 = -13;

/// Apps with an old minimum version ask for camera 0 before they ask how many there are.
fn info(env: &Env, _number: i32, _to_portrait: bool, _info: Ref) -> Result<(), Thrown> {
    Err(env.throw("java/lang/RuntimeException", "Unknown camera ID"))
}

fn connect(_: &Env, _: Ref, _me: Ref, _number: i32, _package: Ref, _to_portrait: bool, _slow: bool) -> i32 {
    REFUSED
}

pub(super) fn register(reg: &mut Registry) {
    let class = "android/hardware/Camera";
    // The object of a camera that refused the app goes too.
    nothing(reg, class, &[("getNumberOfCameras", "()I"), ("native_release", "()V")]);
    reg.class(class).method("_getCameraInfo", "(IZLandroid/hardware/Camera$CameraInfo;)V", info).method(
        "native_setup",
        "(Ljava/lang/Object;ILjava/lang/String;ZZ)I",
        connect,
    );
    // No camera means no driver with names of its own for its settings.
    let class = "android/hardware/camera2/impl/CameraMetadataNative";
    nothing(reg, class, &[("nativeSetupGlobalVendorTagDescriptor", "()I")]);
    nothing(reg, "android/hardware/camera2/DngCreator", &[("nativeClassInit", "()V")]);
}
