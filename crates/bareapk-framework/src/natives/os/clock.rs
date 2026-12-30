//! `android.os.SystemClock`.

use bareapk_os::abi::{CLOCK_BOOTTIME, CLOCK_MONOTONIC, CLOCK_REALTIME, CLOCK_THREAD_CPUTIME_ID};
use bareapk_vm::{Env, Registry};

fn nanos(env: &Env, clock: i32) -> i64 {
    // These four clocks exist on every host.
    env.vm().os().clock_gettime(clock).unwrap_or_default()
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/os/SystemClock")
        .method("uptimeMillis", "()J", |env: &Env| nanos(env, CLOCK_MONOTONIC) / 1_000_000)
        .method("uptimeNanos", "()J", |env: &Env| nanos(env, CLOCK_MONOTONIC))
        .method("elapsedRealtime", "()J", |env: &Env| nanos(env, CLOCK_BOOTTIME) / 1_000_000)
        .method("elapsedRealtimeNanos", "()J", |env: &Env| nanos(env, CLOCK_BOOTTIME))
        .method("currentThreadTimeMillis", "()J", |env: &Env| nanos(env, CLOCK_THREAD_CPUTIME_ID) / 1_000_000)
        .method("currentThreadTimeMicro", "()J", |env: &Env| nanos(env, CLOCK_THREAD_CPUTIME_ID) / 1000)
        .method("currentTimeMicro", "()J", |env: &Env| nanos(env, CLOCK_REALTIME) / 1000);
}
