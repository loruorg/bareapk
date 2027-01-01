//! Places where the platform talks to drivers, developer tools and the security module of a phone. A session has none of
//! them, and says so.

use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::raw::nothing;

/// The context of an ordinary app, as `/proc/self/attr/current` has it.
const APP_CONTEXT: &str = "u:r:untrusted_app:s0:c512,c768";

pub(super) fn register(reg: &mut Registry) {
    const TEXT: &str = "(Ljava/lang/String;)V";
    nothing(
        reg,
        "android/os/GraphicsEnvironment",
        &[
            ("hintActivityLaunch", "()V"),
            ("getShouldUseAngle", "(Ljava/lang/String;)Z"),
            ("isDebuggable", "()Z"),
            ("nativeToggleAngleAsSystemDriver", "(Z)V"),
            ("setAngleInfo", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;)V"),
            ("setDebugLayers", TEXT),
            ("setDebugLayersGLES", TEXT),
            ("setDriverPathAndSphalLibraries", "(Ljava/lang/String;Ljava/lang/String;)V"),
            ("setGpuStats", "(Ljava/lang/String;Ljava/lang/String;JJLjava/lang/String;I)V"),
            ("setInjectLayersPrSetDumpable", "()Z"),
            ("setLayerPaths", "(Ljava/lang/ClassLoader;Ljava/lang/String;)V"),
        ],
    );
    // Each start of an app asks for this, only for a statistic that nobody keeps here. The answer would load the driver of the card.
    reg.class("android/os/GraphicsEnvironment").replace(
        "getVulkanVersion",
        "(Landroid/content/pm/PackageManager;)I",
        |_: &Env, _: Ref, _: Ref| 0i32,
    );
    // A phone keeps statistics of the frames of all apps. Those of a session are in the answers to its controller.
    reg.class("android/graphics/HardwareRenderer$ProcessInitializer").replace(
        "requestBuffer",
        "()V",
        |_: &Env, _: Ref| {},
    );
    // Memory that only drivers of a phone hand out.
    let none = [
        "getDmabufHeapPoolsSizeKb",
        "getDmabufHeapTotalExportedKb",
        "getDmabufMappedSizeKb",
        "getDmabufTotalExportedKb",
        "getGpuPrivateMemoryKb",
        "getGpuTotalUsageKb",
        "getIonHeapsSizeKb",
        "getIonPoolsSizeKb",
        "getZramFreeKb",
    ]
    .map(|name| (name, "()J"));
    nothing(reg, "android/os/Debug", &none);
    nothing(
        reg,
        "android/content/res/ResourceTimer",
        &[
            ("nativeEnableTimers", "(Landroid/content/res/ResourceTimer$Config;)I"),
            ("nativeGetTimers", "([Landroid/content/res/ResourceTimer$Timer;Z)I"),
        ],
    );
    // Each device has the manager. One that takes no hints gives no sessions, which apps expect.
    nothing(
        reg,
        "android/os/PerformanceHintManager",
        &[
            ("nativeCloseSession", "(J)V"),
            ("nativeCreateSession", "(J[IJ)J"),
            ("nativeGetThreadIds", "(J)[I"),
            ("nativeReportActualWorkDuration", "(JJ)V"),
            ("nativeSendHint", "(JI)V"),
            ("nativeSetThreads", "(J[I)V"),
            ("nativeUpdateTargetWorkDuration", "(JJ)V"),
        ],
    );
    reg.class("android/os/PerformanceHintManager")
        .method("nativeAcquireManager", "()J", |_: &Env| 1i64)
        .method("nativeGetPreferredUpdateRateNanos", "(J)J", |_: &Env, _manager: i64| -1i64);
    reg.class("org/apache/harmony/dalvik/ddmc/DdmServer").method("nativeSendChunk", "(I[BII)V", send_chunk);
    nothing(
        reg,
        "org/apache/harmony/dalvik/ddmc/DdmVmInternal",
        &[("setThreadNotifyEnabled", "(Z)V"), ("setRecentAllocationsTrackingEnabled", "(Z)V")],
    );
    // The package service of a phone wants to know which files are loaded, to compile them. Here nobody listens.
    reg.class("dalvik/system/BaseDexClassLoader").replace(
        "reportClassLoaderChain",
        "()V",
        |_: &Env, _: Ref| {},
    );
    // Each library of an app is loaded for its class loader, without a list of namespaces.
    nothing(
        reg,
        "com/android/internal/os/ClassLoaderFactory",
        &[(
            "createClassloaderNamespace",
            "(Ljava/lang/ClassLoader;ILjava/lang/String;Ljava/lang/String;ZLjava/lang/String;Ljava/lang/String;)\
             Ljava/lang/String;",
        )],
    );
    // No warning about old libraries: those of the app load, or the error is an exception.
    // The first one lets developer tools of a phone look at the native memory of an app that can be debugged.
    let methods = [("nInitZygoteChildHeapProfiling", "()V"), ("nPurgePendingResources", "()V")];
    nothing(reg, "android/app/ActivityThread", &methods);
    nothing(reg, "android/app/Activity", &[("getDlWarning", "()Ljava/lang/String;")]);
    nothing(
        reg,
        "android/os/SELinux",
        &[
            ("getFileContext", "(Ljava/lang/String;)Ljava/lang/String;"),
            ("getFileContext", "(Ljava/io/FileDescriptor;)Ljava/lang/String;"),
            ("getPeerContext", "(Ljava/io/FileDescriptor;)Ljava/lang/String;"),
            ("fileSelabelLookup", "(Ljava/lang/String;)Ljava/lang/String;"),
            ("setFSCreateContext", "(Ljava/lang/String;)Z"),
            ("setFileContext", "(Ljava/lang/String;Ljava/lang/String;)Z"),
        ],
    );
    reg.class("android/os/SELinux")
        .method("isSELinuxEnabled", "()Z", |_: &Env| true)
        .method("isSELinuxEnforced", "()Z", |_: &Env| true)
        .method("getContext", "()Ljava/lang/String;", |_: &Env| APP_CONTEXT)
        .method("getPidContext", "(I)Ljava/lang/String;", |_: &Env, _process: i32| APP_CONTEXT)
        .method("native_restorecon", "(Ljava/lang/String;I)Z", |_: &Env, _path: Ref, _flags: i32| true);
}

/// The platform tells the debugger something, for example that a view has changed.
fn send_chunk(env: &Env, kind: i32, data: Ref, from: i32, count: i32) -> Result<(), Thrown> {
    let bytes = env.array_range::<i8>(data, from, count)?.to_vec();
    env.vm().send_to_debugger(env, kind, &bytes.iter().map(|b| *b as u8).collect::<Vec<_>>());
    Ok(())
}
