//! Classes that ask about cameras and the encoders for them. This device has no camera.

use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::raw::nothing;

/// Any number of a camera is wrong.
fn no_camera(env: &Env) -> Thrown {
    env.throw("java/lang/RuntimeException", "Error retrieving camcorder profile params")
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/media/CamcorderProfile")
        .method("native_has_camcorder_profile", "(II)Z", |_: &Env, _camera: i32, _quality: i32| false)
        .method(
            "native_get_camcorder_profile",
            "(II)Landroid/media/CamcorderProfile;",
            |env: &Env, _camera: i32, _quality: i32| Err::<Ref, _>(no_camera(env)),
        )
        .method(
            "native_get_camcorder_profiles",
            "(IIZ)Landroid/media/EncoderProfiles;",
            |_: &Env, _camera: i32, _quality: i32, _advanced: bool| Ref::NULL,
        );
    reg.class("android/media/CameraProfile")
        .method("native_get_num_image_encoding_quality_levels", "(I)I", |_: &Env, _camera: i32| 0)
        .method("native_get_image_encoding_quality_level", "(II)I", |_: &Env, _camera: i32, _n: i32| 0);
    for class in ["CamcorderProfile", "CameraProfile"] {
        nothing(reg, &format!("android/media/{class}"), &[("native_init", "()V")]);
    }
    // Nobody measures the app.
    nothing(reg, "android/media/MediaMetrics", &[("native_submit_bytebuffer", "(Ljava/nio/ByteBuffer;I)I")]);
}
