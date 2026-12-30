//! `android.os.Binder` and the way to the service manager.
//!
//! All services live in the process of the app, so each binder is a plain object and a call is a method call. There is
//! never a `BinderProxy`.

use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use crate::services;

/// The Rust side of a `Binder`. Only its address matters.
struct Holder;

/// What a thread tells about the caller of a service. Every caller is the app itself.
#[derive(Default)]
struct Identity {
    /// `StrictMode` of each thread, by thread number.
    policies: Mutex<std::collections::HashMap<i32, i32>>,
}

const NO_WORK_SOURCE: i32 = -1;

fn uid(env: &Env) -> i32 {
    env.vm().os().getuid() as i32
}

fn pid(env: &Env) -> i32 {
    env.vm().os().getpid()
}

fn clear_identity(env: &Env) -> i64 {
    i64::from(uid(env)) << 32 | i64::from(pid(env))
}

fn policy(env: &Env) -> i32 {
    let tid = env.vm().os().gettid();
    env.vm().extension::<Identity>().policies.lock().get(&tid).copied().unwrap_or(0)
}

fn set_policy(env: &Env, policy: i32) {
    let tid = env.vm().os().gettid();
    let identity = env.vm().extension::<Identity>();
    let mut policies = identity.policies.lock();
    if policy == 0 {
        policies.remove(&tid);
    } else {
        policies.insert(tid, policy);
    }
}

fn holder(env: &Env) -> Peer<Holder> {
    Peer::new(env, Holder)
}

fn finalizer(env: &Env) -> i64 {
    Peer::<Holder>::finalizer(env)
}

fn extension(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    services::binder_extension(env, this)
}

fn set_extension(env: &Env, this: Ref, extension: Ref) -> Result<(), Thrown> {
    services::set_binder_extension(env, this, extension)
}

fn context_object(env: &Env) -> Result<Ref, Thrown> {
    services::service_manager(env)
}

fn no(_: &Env) -> bool {
    false
}

pub(super) fn register(reg: &mut Registry) {
    let nothing = |_: &Env| {};
    reg.class("android/os/Binder")
        .method("getNativeBBinderHolder", "()J", holder)
        .method("getNativeFinalizer", "()J", finalizer)
        .method("getCallingPid", "()I", pid)
        .method("getCallingUid", "()I", uid)
        .method("isDirectlyHandlingTransaction", "()Z", no)
        .method("hasExplicitIdentity", "()Z", no)
        .method("clearCallingIdentity", "()J", clear_identity)
        .method("restoreCallingIdentity", "(J)V", |_: &Env, _: i64| {})
        .method("getThreadStrictModePolicy", "()I", policy)
        .method("setThreadStrictModePolicy", "(I)V", set_policy)
        .method("getCallingWorkSourceUid", "()I", |_: &Env| NO_WORK_SOURCE)
        .method("setCallingWorkSourceUid", "(I)J", |_: &Env, _: i32| i64::from(NO_WORK_SOURCE))
        .method("clearCallingWorkSource", "()J", |_: &Env| i64::from(NO_WORK_SOURCE))
        .method("restoreCallingWorkSource", "(J)V", |_: &Env, _: i64| {})
        .method("flushPendingCommands", "()V", nothing)
        .method("blockUntilThreadAvailable", "()V", nothing)
        .method("markVintfStability", "()V", |_: &Env, _: Ref| {})
        .method("forceDowngradeToSystemStability", "()V", |_: &Env, _: Ref| {})
        .method("getExtension", "()Landroid/os/IBinder;", extension)
        .method("setExtension", "(Landroid/os/IBinder;)V", set_extension);
    reg.class("com/android/internal/os/BinderInternal")
        .method("getContextObject", "()Landroid/os/IBinder;", context_object)
        .method("joinThreadPool", "()V", nothing)
        .method("disableBackgroundScheduling", "(Z)V", |_: &Env, _: bool| {})
        .method("setMaxThreads", "(I)V", |_: &Env, _: i32| {})
        .method("handleGc", "()V", nothing)
        .method("nGetBinderProxyCount", "(I)I", |_: &Env, _: i32| 0)
        .method("nSetBinderProxyCountEnabled", "(Z)V", |_: &Env, _: bool| {})
        .method("nSetBinderProxyCountWatermarks", "(II)V", |_: &Env, _: i32, _: i32| {});
    reg.class("com/android/internal/os/RuntimeInit").method("nativeFinishInit", "()V", nothing).method(
        "nativeSetExitWithoutCleanup",
        "(Z)V",
        |_: &Env, _: bool| {},
    );
}
