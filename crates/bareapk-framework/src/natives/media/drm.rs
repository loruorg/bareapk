//! `android.media.MediaDrm` and `MediaCrypto` of a device that knows no scheme for protected content. Apps ask before they use
//! one, or hear it from the exception.

use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::raw::nothing;

pub(super) fn register(reg: &mut Registry) {
    let none =
        |env: &Env, class: &str| env.throw(class, "Failed to instantiate drm object: no scheme is supported");
    reg.class("android/media/MediaDrm")
        .method("getSupportedCryptoSchemesNative", "()[B", |env: &Env| env.new_array_from::<i8>(&[]))
        .method(
            "isCryptoSchemeSupportedNative",
            "([BLjava/lang/String;I)Z",
            |_: &Env, _: Ref, _: Ref, _: i32| false,
        )
        .method(
            "native_setup",
            "(Ljava/lang/Object;[BLjava/lang/String;)V",
            move |env: &Env, _: Ref, _: Ref, _: Ref, _: Ref| {
                Err::<(), Thrown>(none(env, "android/media/UnsupportedSchemeException"))
            },
        );
    reg.class("android/media/MediaCrypto")
        .method("isCryptoSchemeSupportedNative", "([B)Z", |_: &Env, _: Ref| false)
        .method("native_setup", "([B[B)V", move |env: &Env, _: Ref, _: Ref, _: Ref| {
            Err::<(), Thrown>(none(env, "android/media/MediaCryptoException"))
        });
    // No object ever has something to release.
    nothing(reg, "android/media/MediaDrm", &[("native_init", "()V"), ("native_release", "()V")]);
    let methods = [("native_init", "()V"), ("native_finalize", "()V"), ("release", "()V")];
    nothing(reg, "android/media/MediaCrypto", &methods);
}
