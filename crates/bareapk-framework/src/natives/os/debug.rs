//! Tracing and other tools for developers, which are off.

use bareapk_os::ProcessMemory;
use bareapk_vm::{Env, Ref, Registry, Thrown};

fn no_tags(_: &Env) -> i64 {
    0
}

fn on_off(_: &Env, _: bool) {}

fn begin(_: &Env, _tag: i64, _name: Option<String>) {}

fn end(_: &Env, _tag: i64) {}

fn counter(_: &Env, _tag: i64, _name: Option<String>, _value: i64) {}

fn async_event(_: &Env, _tag: i64, _name: Option<String>, _cookie: i32) {}

fn track_begin(_: &Env, _tag: i64, _track: Option<String>, _name: Option<String>, _cookie: i32) {}

fn track_instant(_: &Env, _tag: i64, _track: Option<String>, _name: Option<String>) {}

/// Bytes that the process has on the heap of its machine code: all that is not an object of Java.
fn native_heap(env: &Env) -> i64 {
    let memory = env.vm().os().own_memory();
    (memory.proportional - memory.objects) as i64
}

fn free_native_heap(_: &Env) -> i64 {
    0
}

/// Proportional set size in KB.
fn pss(env: &Env) -> i64 {
    env.vm().os().own_memory().proportional as i64 / 1024
}

fn pss_of(env: &Env, pid: i32, _uss_swap: Ref, _memtrack: Ref) -> i64 {
    env.vm().os().memory_of(pid).unwrap_or_default().proportional as i64 / 1024
}

/// Fills a `Debug.MemoryInfo` in KB: the objects of Java, and everything else as machine code has it. What the program shares
/// with others is not known on every system, so all of it counts as the app's own.
fn fill(env: &Env, memory: &ProcessMemory, out: Ref) -> Result<(), Thrown> {
    let kinds = [("Pss", memory.proportional), ("PrivateDirty", memory.private), ("Rss", memory.resident)];
    for (kind, all) in kinds {
        for (part, bytes) in [("dalvik", memory.objects), ("native", all - memory.objects)] {
            env.set_field(out, &format!("{part}{kind}"), (bytes >> 10) as i32)?;
        }
    }
    Ok(())
}

fn memory_info(env: &Env, out: Ref) -> Result<(), Thrown> {
    fill(env, &env.vm().os().own_memory(), out)
}

/// False for the process of somebody else, about which an app learns nothing.
pub(crate) fn memory_info_of(env: &Env, pid: i32, out: Ref) -> Result<bool, Thrown> {
    let memory = env.vm().os().memory_of(pid);
    memory.as_ref().map(|memory| fill(env, memory, out)).transpose().map(|done| done.is_some())
}

/// `Debug.getMemInfo`: lines of `/proc/meminfo` in the order of the constants `MEMINFO_*`.
fn mem_info(env: &Env, out: Ref) -> Result<(), Thrown> {
    const LINES: [&str; 26] = [
        "MemTotal",
        "MemFree",
        "Buffers",
        "Cached",
        "Shmem",
        "Slab",
        "SReclaimable",
        "SUnreclaim",
        "SwapTotal",
        "SwapFree",
        // Packed memory has a file of its own.
        "",
        "Mapped",
        "VmallocUsed",
        "PageTables",
        "KernelStack",
        "KReclaimable",
        "Active",
        "Inactive",
        "Unevictable",
        "MemAvailable",
        "Active(anon)",
        "Inactive(anon)",
        "Active(file)",
        "Inactive(file)",
        "CmaTotal",
        "CmaFree",
    ];
    let text = crate::files::read(env.vm().os(), "/proc/meminfo").map_err(|e| env.throw_io(e.message()))?;
    let text = String::from_utf8_lossy(&text);
    let value = |name: &str| {
        let line = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        line.trim().trim_end_matches(" kB").parse::<i64>().ok()
    };
    let out = env.elements::<i64>(out)?;
    for (n, name) in LINES.iter().enumerate().take(out.len()) {
        out.set(n, value(name).unwrap_or(0));
    }
    Ok(())
}

fn count(_: &Env) -> i32 {
    0
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/os/Trace")
        .method("nativeGetEnabledTags", "()J", no_tags)
        .method("nativeSetAppTracingAllowed", "(Z)V", on_off)
        .method("nativeSetTracingEnabled", "(Z)V", on_off)
        .method("nativeTraceBegin", "(JLjava/lang/String;)V", begin)
        .method("nativeTraceEnd", "(J)V", end)
        .method("nativeTraceCounter", "(JLjava/lang/String;J)V", counter)
        .method("nativeAsyncTraceBegin", "(JLjava/lang/String;I)V", async_event)
        .method("nativeAsyncTraceEnd", "(JLjava/lang/String;I)V", async_event)
        .method("nativeAsyncTraceForTrackBegin", "(JLjava/lang/String;Ljava/lang/String;I)V", track_begin)
        .method("nativeAsyncTraceForTrackEnd", "(JLjava/lang/String;I)V", async_event)
        .method("nativeInstant", "(JLjava/lang/String;)V", begin)
        .method("nativeInstantForTrack", "(JLjava/lang/String;Ljava/lang/String;)V", track_instant);
    reg.class("android/os/Debug")
        .method("getNativeHeapSize", "()J", native_heap)
        .method("getNativeHeapAllocatedSize", "()J", native_heap)
        .method("getNativeHeapFreeSize", "()J", free_native_heap)
        .method("getMemoryInfo", "(Landroid/os/Debug$MemoryInfo;)V", memory_info)
        .method("getMemoryInfo", "(ILandroid/os/Debug$MemoryInfo;)Z", memory_info_of)
        .method("getPss", "()J", pss)
        .method("getMemInfo", "([J)V", mem_info)
        .method("getPss", "(I[J[J)J", pss_of)
        .method("getBinderLocalObjectCount", "()I", count)
        .method("getBinderProxyObjectCount", "()I", count)
        .method("getBinderDeathObjectCount", "()I", count)
        .method("getBinderReceivedTransactions", "()I", count)
        .method("getBinderSentTransactions", "()I", count);
}
