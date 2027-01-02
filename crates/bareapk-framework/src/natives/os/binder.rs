//! `android.os.Binder` and the way to the service manager.
//!
//! The services live in the first process of the app, so there each binder is a plain object and a call is a method call. The
//! tokens of activities are a `BinderProxy`, because the app must see that they belong to the system. What another process has
//! is one too, and its calls go through [`remote`](super::remote).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bareapk_os::Os;
use bareapk_shell::User;
use bareapk_vm::{Attached, Env, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::{front, remote};
use crate::services;

/// The Rust side of a `Binder`. Only its number matters, by which other processes know the object.
struct Holder;

/// The number of a binder of this process.
pub(super) fn number(env: &Env, binder: Ref) -> Result<u64, Thrown> {
    let number = env.field::<i64>(binder, "mObject")?;
    if number == 0 {
        // A binder that Java code has thrown out of its constructor.
        return Err(env.throw_state("the binder is not complete"));
    }
    Ok(number as u64)
}

/// The process that has called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Caller {
    /// 0 for a call without an answer.
    pub pid: i32,
    pub uid: i32,
}

/// What a thread tells about the caller of a service.
#[derive(Default)]
struct Identity {
    /// `StrictMode` of each thread, by thread number.
    policies: Mutex<HashMap<i32, i32>>,
    /// Threads that run a method of the app for the system. On all others the caller is the app itself.
    systems: Mutex<HashSet<i32>>,
    /// Threads that work on a call of another process.
    callers: Mutex<HashMap<i32, Caller>>,
    /// Threads that have said themselves who the caller is.
    explicit: Mutex<HashSet<i32>>,
    /// The user for whom a thread works, when it has said one.
    work_sources: Mutex<HashMap<i32, i32>>,
}

/// A binder of another process that does nothing. It is good for tokens.
pub(crate) fn proxy(env: &Env) -> Result<Ref, Thrown> {
    env.new_object("android/os/BinderProxy", "(J)V", (0i64,))
}

/// Names of threads that answer calls from other processes.
pub(crate) fn names(os: &Os, numbers: impl IntoIterator<Item = u32>) -> Vec<String> {
    numbers.into_iter().map(|number| format!("binder:{}_{number:X}", os.getpid())).collect()
}

/// A thread for the calls of a service of Android into the app. On a phone they come from another process.
pub(crate) fn attach(vm: &Arc<Vm>) -> std::io::Result<Attached> {
    let os = vm.os();
    let start = format!("binder:{}_", os.getpid());
    let name = os.awaited_thread(&start).unwrap_or_else(|| {
        let others = os.threads().iter().filter(|thread| thread.name().starts_with("binder:")).count();
        format!("{start}{:X}", others + 1)
    });
    vm.attach_java(&name, true)
}

/// Number of the user of the system, and a process that is not that of the app.
pub(super) const SYSTEM_UID: i32 = 1000;
pub(super) const SYSTEM_PID: i32 = 1;

/// Runs a method of a binder of the app as the system does. The app sees that in `Binder.getCallingUid` and in checks of
/// permissions.
pub(crate) fn as_system<R>(env: &Env, call: impl FnOnce() -> R) -> R {
    let tid = env.vm().os().gettid();
    let identity = env.vm().extension::<Identity>();
    let is_first = identity.systems.lock().insert(tid);
    let out = call();
    if is_first {
        identity.systems.lock().remove(&tid);
    }
    out
}

/// Runs a method of a binder for another process. What the thread has said about its caller before counts again after it.
pub(super) fn for_caller<R>(env: &Env, caller: Caller, call: impl FnOnce() -> R) -> R {
    let (tid, identity) = (env.vm().os().gettid(), env.vm().extension::<Identity>());
    let was_system = identity.systems.lock().remove(&tid);
    let was_explicit = identity.explicit.lock().remove(&tid);
    let before = identity.callers.lock().insert(tid, caller);
    let policy = policy(env);
    let out = call();
    set_policy(env, policy);
    match before {
        Some(before) => identity.callers.lock().insert(tid, before),
        None => identity.callers.lock().remove(&tid),
    };
    for (was, all) in [(was_system, &identity.systems), (was_explicit, &identity.explicit)] {
        if was {
            all.lock().insert(tid);
        } else {
            all.lock().remove(&tid);
        }
    }
    out
}

/// If this thread runs a method of the app for the system now.
pub(super) fn is_system(env: &Env) -> bool {
    env.vm().extension::<Identity>().systems.lock().contains(&env.vm().os().gettid())
}

/// The caller on a thread that works for another process.
fn other(env: &Env) -> Option<Caller> {
    env.vm().extension::<Identity>().callers.lock().get(&env.vm().os().gettid()).copied()
}

/// Whoever calls, from the system over another process to the app itself.
fn calling(env: &Env) -> Caller {
    if is_system(env) {
        return Caller { pid: SYSTEM_PID, uid: SYSTEM_UID };
    }
    other(env).unwrap_or_else(|| Caller { pid: pid(env), uid: uid(env) })
}

fn calling_uid(env: &Env) -> i32 {
    calling(env).uid
}

/// If a tool calls that somebody has started on the command line.
pub(crate) fn is_from_shell(env: &Env) -> bool {
    other(env).is_some_and(|caller| [User::SHELL.uid as i32, User::ROOT.uid as i32].contains(&caller.uid))
}

/// If the system calls, and not the app.
pub(crate) fn is_from_system(env: &Env) -> bool {
    calling_uid(env) == SYSTEM_UID
}

/// The process that has called, or this one.
pub(crate) fn calling_pid(env: &Env) -> i32 {
    calling(env).pid
}

fn is_call(env: &Env) -> bool {
    is_system(env) || other(env).is_some()
}

const NO_WORK_SOURCE: i32 = -1;

fn work_source(env: &Env) -> i32 {
    let tid = env.vm().os().gettid();
    env.vm().extension::<Identity>().work_sources.lock().get(&tid).copied().unwrap_or(NO_WORK_SOURCE)
}

/// Gives the one before as the token for [`restore_work_source`].
fn set_work_source(env: &Env, uid: i32) -> i64 {
    let before = work_source(env);
    let tid = env.vm().os().gettid();
    let identity = env.vm().extension::<Identity>();
    let mut all = identity.work_sources.lock();
    if uid == NO_WORK_SOURCE {
        all.remove(&tid)
    } else {
        all.insert(tid, uid)
    };
    before.into()
}

fn restore_work_source(env: &Env, token: i64) {
    set_work_source(env, token as i32);
}

/// Gives a thread to the binders for good. No call of another process comes, so it rests until the runtime ends.
fn join_pool(env: &Env) -> Result<(), Thrown> {
    loop {
        env.call_static::<()>("java/lang/Thread", "sleep", "(J)V", (i64::MAX,))?;
    }
}

fn uid(env: &Env) -> i32 {
    env.vm().os().getuid() as i32
}

fn pid(env: &Env) -> i32 {
    env.vm().os().getpid()
}

/// The bit of a token for a thread that had said who the caller is. No process has such a high number.
const EXPLICIT: i64 = 1 << 30;

fn is_explicit(env: &Env) -> bool {
    env.vm().extension::<Identity>().explicit.lock().contains(&env.vm().os().gettid())
}

/// From here on the caller is the app itself. The answer names the one before.
fn clear_identity(env: &Env) -> i64 {
    let Caller { pid, uid } = calling(env);
    let mut token = i64::from(uid) << 32 | i64::from(pid);
    let (tid, identity) = (env.vm().os().gettid(), env.vm().extension::<Identity>());
    identity.systems.lock().remove(&tid);
    identity.callers.lock().remove(&tid);
    if !identity.explicit.lock().insert(tid) {
        token |= EXPLICIT;
    }
    token
}

fn restore_identity(env: &Env, token: i64) {
    let (tid, identity) = (env.vm().os().gettid(), env.vm().extension::<Identity>());
    let caller = Caller { pid: (token & (EXPLICIT - 1)) as i32, uid: (token >> 32) as i32 };
    if caller.uid == SYSTEM_UID {
        identity.systems.lock().insert(tid);
    } else if caller != (Caller { pid: pid(env), uid: uid(env) }) {
        identity.callers.lock().insert(tid, caller);
    }
    if token & EXPLICIT == 0 {
        identity.explicit.lock().remove(&tid);
    }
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

pub(super) fn register(reg: &mut Registry) {
    let nothing = |_: &Env| {};
    reg.class("android/os/Binder")
        .method("getNativeBBinderHolder", "()J", holder)
        .method("getNativeFinalizer", "()J", finalizer)
        .method("getCallingPid", "()I", calling_pid)
        .method("getCallingUid", "()I", calling_uid)
        .method("isDirectlyHandlingTransaction", "()Z", is_call)
        .method("hasExplicitIdentity", "()Z", is_explicit)
        .method("clearCallingIdentity", "()J", clear_identity)
        .method("restoreCallingIdentity", "(J)V", restore_identity)
        .method("getThreadStrictModePolicy", "()I", policy)
        .method("setThreadStrictModePolicy", "(I)V", set_policy)
        .method("getCallingWorkSourceUid", "()I", work_source)
        .method("setCallingWorkSourceUid", "(I)J", set_work_source)
        .method("clearCallingWorkSource", "()J", |env: &Env| set_work_source(env, NO_WORK_SOURCE))
        .method("restoreCallingWorkSource", "(J)V", restore_work_source)
        .method("flushPendingCommands", "()V", nothing)
        .method("blockUntilThreadAvailable", "()V", nothing)
        .method("markVintfStability", "()V", |_: &Env, _: Ref| {})
        .method("forceDowngradeToSystemStability", "()V", |_: &Env, _: Ref| {})
        .method("getExtension", "()Landroid/os/IBinder;", extension)
        .method("setExtension", "(Landroid/os/IBinder;)V", set_extension);
    reg.class("android/os/BinderProxy")
        .method("getNativeFinalizer", "()J", finalizer)
        .method("getExtension", "()Landroid/os/IBinder;", |_: &Env, _this: Ref| Ref::NULL)
        .method("getInterfaceDescriptor", "()Ljava/lang/String;", remote::interface)
        .method("queryLocalInterface", "(Ljava/lang/String;)Landroid/os/IInterface;", front::local)
        .method("isBinderAlive", "()Z", remote::is_alive)
        .method("pingBinder", "()Z", remote::ping)
        .method(
            "linkToDeath",
            "(Landroid/os/IBinder$DeathRecipient;I)V",
            |env: &Env, this: Ref, recipient: Ref, _flags: i32| remote::link(env, this, recipient),
        )
        .method(
            "unlinkToDeath",
            "(Landroid/os/IBinder$DeathRecipient;I)Z",
            |env: &Env, this: Ref, recipient: Ref, _flags: i32| remote::unlink(env, this, recipient),
        )
        .method("transactNative", "(ILandroid/os/Parcel;Landroid/os/Parcel;I)Z", remote::transact);
    reg.class("com/android/internal/os/BinderInternal")
        .method("getContextObject", "()Landroid/os/IBinder;", context_object)
        .method("joinThreadPool", "()V", join_pool)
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
