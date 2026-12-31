//! Cameras: this device has none.

use bareapk_vm::Registry;

use crate::raw::nothing;

pub(super) fn register(reg: &mut Registry) {
    nothing(reg, "android/hardware/Camera", &[("getNumberOfCameras", "()I")]);
    // No camera means no driver with names of its own for its settings.
    let class = "android/hardware/camera2/impl/CameraMetadataNative";
    nothing(reg, class, &[("nativeSetupGlobalVendorTagDescriptor", "()I")]);
    nothing(reg, "android/hardware/camera2/DngCreator", &[("nativeClassInit", "()V")]);
}
