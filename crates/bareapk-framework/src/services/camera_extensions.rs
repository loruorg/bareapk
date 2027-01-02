//! Effects such as night or blur that the maker of a phone adds to its cameras. This phone has none, and says so at once: an app that
//! gets no answer waits for a second.

use bareapk_vm::{Env, Kind, Ref, This, Thrown};

use crate::java;

const PACKAGE: &str = "com.android.cameraextensions";
const PROXY: &str = "android/hardware/camera2/extension/ICameraExtensionsProxyService";
const CLASS: &str = "com/android/internal/service/camera_extensions";

/// If an app binds to the service of the effects.
pub(super) fn is_meant(env: &Env, intent: Ref) -> Result<bool, Thrown> {
    let name: Ref = env.call(intent, "getComponent", "()Landroid/content/ComponentName;", ())?;
    if name.is_null() {
        return Ok(false);
    }
    let package = java::string(env, env.call(name, "getPackageName", "()Ljava/lang/String;", ())?)?;
    Ok(package.as_deref() == Some(PACKAGE))
}

/// Gives an `IServiceConnection` a service that lets nobody in.
pub(super) fn connect(env: &Env, intent: Ref, connection: Ref) -> Result<(), Thrown> {
    Kind::ensure(env, CLASS, || {
        Kind::new(CLASS, "android/os/Binder", &[PROXY])
            .method("registerClient", |_: &This<()>, _: &Env| -1i64)
            .method("unregisterClient", |_: &This<()>, _: &Env, _client: i64| {})
            .method("advancedExtensionsSupported", |_: &This<()>, _: &Env| false)
            .method("initializeSession", |_: &This<()>, env: &Env, callback: Ref| {
                env.call::<()>(callback, "onFailure", "()V", ())
            })
            .method("releaseSession", |_: &This<()>, _: &Env| {})
            .method("initializePreviewExtension", |_: &This<()>, _: &Env, _kind: i32| Ref::NULL)
            .method("initializeImageExtension", |_: &This<()>, _: &Env, _kind: i32| Ref::NULL)
            .method("initializeAdvancedExtension", |_: &This<()>, _: &Env, _kind: i32| Ref::NULL)
    })?;
    let service = super::publish(env, env.new_of_kind(CLASS, "()V", (), ())?, PROXY)?;
    let name: Ref = env.call(intent, "getComponent", "()Landroid/content/ComponentName;", ())?;
    let types = "(Landroid/content/ComponentName;Landroid/os/IBinder;Z)V";
    env.call(connection, "connected", types, (name, service, false))
}
