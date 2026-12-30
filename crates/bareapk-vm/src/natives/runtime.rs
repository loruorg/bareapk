//! `dalvik.system`: facts about the runtime, and DEX files that apps open.

use std::sync::Arc;
use std::sync::atomic::Ordering::*;

use crate::class::dexfile::{Bytes, DexFile};
use crate::class::loader::descriptor_of;
use crate::class::{Class, dotted};
use crate::object::{Ref, array_data, shift_of};
use crate::{Env, Registry, Thrown, Vm};

pub(super) fn register(reg: &mut Registry) {
    vm_runtime(reg);
    vm_debug(reg);
    dex_files(reg);
    reg.class("java/lang/VMClassLoader")
        .method(
            "findLoadedClass",
            "(Ljava/lang/ClassLoader;Ljava/lang/String;)Ljava/lang/Class;",
            |env: &Env, loader: Ref, name: String| {
                let known = env.loader_of_object(loader)?.known(&descriptor_of(&name.replace('.', "/")));
                Ok(known.map(Class::object))
            },
        )
        .method("getBootClassPathEntries", "()[Ljava/lang/String;", |env: &Env| {
            // Java code opens these for resources. The image has those of all JARs in one file.
            const RESOURCES: &str = "/system/framework/resources.jar";
            let there = env.vm().os().stat(RESOURCES).is_ok();
            env.new_string_array(if there { &[RESOURCES] } else { &[][..] })
        });
    reg.class("sun/misc/Version")
        .method("getJdkVersionInfo", "()V", |env: &Env| {
            for name in [
                "jdk_major_version",
                "jdk_minor_version",
                "jdk_micro_version",
                "jdk_update_version",
                "jdk_build_number",
            ] {
                env.set_static_field("sun/misc/Version", name, 0i32)?;
            }
            Ok(())
        })
        .method("getJvmVersionInfo", "()Z", |_: &Env| false)
        .method("getJdkSpecialVersion", "()Ljava/lang/String;", |_: &Env| "")
        .method("getJvmSpecialVersion", "()Ljava/lang/String;", |_: &Env| "");
}

fn boot_jars(vm: &Vm) -> Vec<String> {
    let mut jars: Vec<String> = Vec::new();
    for file in vm.boot_loader().path.get().map_or(&[][..], |p| &p.files) {
        if jars.last() != Some(&file.location) {
            jars.push(file.location.clone());
        }
    }
    jars
}

fn vm_runtime(reg: &mut Registry) {
    let nothing = |_: &Env, _: Ref| ();
    let mut c = reg.class("dalvik/system/VMRuntime");
    for name in [
        "clampGrowthLimit",
        "clearGrowthLimit",
        "notifyStartupCompleted",
        "preloadDexCaches",
        "startHeapTaskProcessor",
    ] {
        c.method(name, "()V", nothing);
    }
    c.method("addressOf", "(Ljava/lang/Object;)J", |env: &Env, _: Ref, array: Ref| {
        if array.is_null() || !env.class_of(array).is_array() {
            return Err(env.throw_argument("not an array"));
        }
        // Objects do not move, so each array has a fixed address.
        let shift = shift_of(env.class_of(array).letter);
        let data = env.at(array.offset() + array_data(shift));
        env.lend(data, env.length_of(array).unwrap_or(0) << shift);
        Ok(data as i64)
    })
    .method("bootClassPath", "()Ljava/lang/String;", |env: &Env, _: Ref| boot_jars(env.vm()).join(":"))
    .method("classPath", "()Ljava/lang/String;", |env: &Env, _: Ref| env.vm().options.class_path.clone())
    .method("getFinalizerTimeoutMs", "()J", |_: &Env, _: Ref| 10_000i64)
    .method("getTargetHeapUtilization", "()F", |_: &Env, _: Ref| 0.75f32)
    .method("nativeSetTargetHeapUtilization", "(F)V", |_: &Env, _: Ref, _: f32| ())
    .method("is64Bit", "()Z", |env: &Env, _: Ref| env.vm().instruction_set() != "arm")
    .method("isCheckJniEnabled", "()Z", |_: &Env, _: Ref| false)
    .method("isJavaDebuggable", "()Z", |_: &Env, _: Ref| false)
    .method("isNativeDebuggable", "()Z", |_: &Env, _: Ref| false)
    .method("newNonMovableArray", "(Ljava/lang/Class;I)Ljava/lang/Object;", new_array)
    .method("newUnpaddedArray", "(Ljava/lang/Class;I)Ljava/lang/Object;", new_array)
    .method("notifyNativeAllocationsInternal", "()V", |env: &Env, _: Ref| env.collect_if_due())
    .method("registerNativeAllocation", "(J)V", |env: &Env, _: Ref, bytes: i64| {
        env.vm().heap().note_native(usize::try_from(bytes).unwrap_or(0));
        env.collect_if_due();
    })
    .method("registerNativeFree", "(J)V", |_: &Env, _: Ref, _: i64| ())
    .method("properties", "()[Ljava/lang/String;", |env: &Env, _: Ref| {
        let all: Vec<String> = env.vm().options.properties.iter().map(|(k, v)| format!("{k}={v}")).collect();
        env.new_string_array(&all)
    })
    .method("requestConcurrentGC", "()V", |env: &Env, _: Ref| env.collect_garbage())
    .method("requestHeapTrim", "()V", |env: &Env, _: Ref| env.vm().heap().trim())
    .method("trimHeap", "()V", |env: &Env, _: Ref| env.vm().heap().trim())
    .method("runHeapTasks", "()V", |env: &Env, _: Ref| env.deliver_references())
    .method("stopHeapTaskProcessor", "()V", |env: &Env, _: Ref| env.vm().tasks.stop())
    .method("setDisabledCompatChangesNative", "([J)V", |_: &Env, _: Ref, _: Ref| ())
    .method("setHiddenApiAccessLogSamplingRate", "(I)V", |_: &Env, _: Ref, _: i32| ())
    .method("setHiddenApiExemptions", "([Ljava/lang/String;)V", |_: &Env, _: Ref, _: Ref| ())
    .method("setTargetSdkVersionNative", "(I)V", |env: &Env, _: Ref, v: i32| {
        env.vm().target_sdk.store(v, Relaxed)
    })
    .method("updateProcessState", "(I)V", |_: &Env, _: Ref, _: i32| ())
    .method("vmInstructionSet", "()Ljava/lang/String;", |env: &Env, _: Ref| env.vm().instruction_set())
    .method("vmLibrary", "()Ljava/lang/String;", |_: &Env, _: Ref| "libart.so")
    .method("vmVersion", "()Ljava/lang/String;", |_: &Env, _: Ref| "2.1.0")
    .method("bootCompleted", "()V", |_: &Env| ())
    .method("getBaseApkOptimizationInfo", "()Ldalvik/system/DexFile$OptimizationInfo;", |_: &Env| Ref::NULL)
    .method("getCurrentInstructionSet", "()Ljava/lang/String;", |env: &Env| env.vm().instruction_set())
    .method("getNotifyNativeInterval", "()I", |_: &Env| 384)
    .method("getSdkVersionNative", "(I)I", |env: &Env, default: i32| env.vm().api_level().unwrap_or(default))
    .method("isBootClassPathOnDisk", "(Ljava/lang/String;)Z", |_: &Env, _: Ref| true)
    .method("isValidClassLoaderContext", "(Ljava/lang/String;)Z", |_: &Env, _: Ref| true)
    .method(
        "registerAppInfo",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;I)V",
        |_: &Env, _: Ref, _: Ref, _: Ref, _: Ref, _: i32| (),
    )
    .method("registerSensitiveThread", "()V", |_: &Env| ())
    .method("resetJitCounters", "()V", |_: &Env| ())
    .method("setDedupeHiddenApiWarnings", "(Z)V", |_: &Env, _: bool| ())
    .method("setProcessDataDirectory", "(Ljava/lang/String;)V", |_: &Env, _: Ref| ())
    .method("setProcessPackageName", "(Ljava/lang/String;)V", |_: &Env, _: Ref| ())
    .method("setSystemDaemonThreadPriority", "()V", |_: &Env| ());
}

fn new_array(env: &Env, _: Ref, class: Ref, len: i32) -> Result<Ref, Thrown> {
    if class.is_null() {
        return Err(env.throw_null("element class == null"));
    }
    env.alloc_array(env.array_of(env.class_static(class))?, len)
}

impl Env {
    pub(crate) fn collect_if_due(&self) {
        if self.vm().heap().wants_collection() {
            self.vm().collect(self, false, Some(self.vm().gc_count()));
        }
    }

    /// The work of the daemon that hands dead references to `ReferenceQueue`. Returns when the runtime ends.
    fn deliver_references(&self) -> Result<(), Thrown> {
        let vm = self.vm().clone();
        while self.blocking(|| vm.tasks.wait()) {
            let list = vm.pending.swap(0, Relaxed);
            if list != 0 {
                self.invoke_raw(vm.known().queue_add, &[list])?;
            }
        }
        Ok(())
    }
}

impl Vm {
    /// The instruction set in the words of the platform. It is that of the libraries of the app, not of the host.
    fn instruction_set(&self) -> &'static str {
        match self.os().uname().machine.as_str() {
            "x86_64" => "x86_64",
            "armv8l" => "arm",
            _ => "arm64",
        }
    }

    /// The API level that `image.json` has.
    pub fn api_level(&self) -> Option<i32> {
        *self.api_level.get_or_init(|| {
            let text = std::fs::read_to_string(self.image().join("image.json")).ok()?;
            let rest = text.split_once("\"api\"")?.1.trim_start().strip_prefix(':')?.trim_start();
            let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            rest[..end].parse().ok()
        })
    }

    /// The clock that `SystemClock.uptimeMillis` has too. Android code compares the two.
    pub(crate) fn nano_time(&self) -> i64 {
        self.os().monotonic_nanos()
    }
}

fn vm_debug(reg: &mut Registry) {
    let mut c = reg.class("dalvik/system/VMDebug");
    c.method("isDebuggerConnected", "()Z", |_: &Env| false)
        .method("isDebuggingEnabled", "()Z", |_: &Env| false)
        .method("lastDebuggerActivity", "()J", |_: &Env| -1i64)
        .method("getLoadedClassCount", "()I", |env: &Env| env.vm().classes().len() as i32)
        .method("getVmFeatureList", "()[Ljava/lang/String;", |env: &Env| env.new_string_array::<&str>(&[]))
        .method("getMethodTracingMode", "()I", |_: &Env| 0)
        .method("allowHiddenApiReflectionFrom", "(Ljava/lang/Class;)V", |_: &Env, _: Ref| ())
        .method(
            "countInstancesOfClass",
            "(Ljava/lang/Class;Z)J",
            |env: &Env, class: Ref, assignable: bool| count_instances(env, &[class], assignable)[0],
        )
        .method(
            "countInstancesOfClasses",
            "([Ljava/lang/Class;Z)[J",
            |env: &Env, classes: Ref, assignable: bool| {
                let classes = env.read_array::<Ref>(classes)?;
                env.new_array_from(&count_instances(env, &classes, assignable))
            },
        )
        .method("getRuntimeStatInternal", "(I)Ljava/lang/String;", |env: &Env, id: i32| {
            runtime_stats(env).get(id as usize).cloned()
        })
        .method("getRuntimeStatsInternal", "()[Ljava/lang/String;", |env: &Env| {
            env.new_string_array(&runtime_stats(env))
        })
        .method("threadCpuTimeNanos", "()J", |_: &Env| -1i64);
}

/// In the order of the numbers that `VMDebug` has for them.
fn runtime_stats(env: &Env) -> Vec<String> {
    let s = env.vm().gc_stats();
    let live = env.vm().heap().used();
    [s.count, s.paused_us / 1000, live as u64, 0, s.count, s.paused_us / 1000, 0, 0]
        .map(|v| v.to_string())
        .to_vec()
}

fn count_instances(env: &Env, classes: &[Ref], assignable: bool) -> Vec<i64> {
    env.collect_garbage();
    let vm = env.vm().clone();
    let world = env.blocking(|| vm.threads.world.lock().unwrap_or_else(|e| e.into_inner()));
    let stopped = vm.stop_world(Some(env), world);
    let wanted: Vec<Option<&Class>> =
        classes.iter().map(|c| c.non_null().map(|c| env.class_from_object(c))).collect();
    let mut counts = vec![0; wanted.len()];
    vm.heap().each_object(|o| {
        let is = vm.class_at(o);
        for (n, c) in counts.iter_mut().zip(&wanted) {
            *n += i64::from(c.is_some_and(|c| is == c || assignable && is.is_subclass_of(c)));
        }
    });
    drop(stopped);
    counts
}

fn dex_files(reg: &mut Registry) {
    let filter = |_: &Env, name: String| {
        matches!(
            &name[..],
            "assume-verified"
                | "verify"
                | "space-profile"
                | "space"
                | "speed-profile"
                | "speed"
                | "everything"
                | "everything-profile"
        )
    };
    reg.class("dalvik/system/DexFile")
        .method(
            "openDexFileNative",
            "(Ljava/lang/String;Ljava/lang/String;ILjava/lang/ClassLoader;[Ldalvik/system/DexPathList$Element;)Ljava/lang/Object;",
            |env: &Env, path: String, _: Ref, _: i32, _: Ref, _: Ref| open_file(env, &path),
        )
        .method(
            "openInMemoryDexFilesNative",
            "([Ljava/nio/ByteBuffer;[[B[I[ILjava/lang/ClassLoader;[Ldalvik/system/DexPathList$Element;)Ljava/lang/Object;",
            open_memory,
        )
        .method(
            "defineClassNative",
            "(Ljava/lang/String;Ljava/lang/ClassLoader;Ljava/lang/Object;Ldalvik/system/DexFile;)Ljava/lang/Class;",
            |env: &Env, name: String, loader: Ref, cookie: Ref, _: Ref| {
                let descriptor = descriptor_of(&name.replace('.', "/"));
                let loader = env.loader_of_object(loader)?;
                for file in env.cookie_files(cookie)? {
                    if let Some(def) = file.find_class(&descriptor) {
                        return env.define(loader, file, def).map(Class::object);
                    }
                }
                Ok(Ref::NULL)
            },
        )
        .method("getClassNameList", "(Ljava/lang/Object;)[Ljava/lang/String;", |env: &Env, cookie: Ref| {
            let mut names = Vec::new();
            for file in env.cookie_files(cookie)? {
                let types = file.dex.class_defs().filter_map(|c| file.dex.type_name(c.class).ok());
                names.extend(types.map(|n| dotted(n.as_bytes())));
            }
            names.sort();
            names.dedup();
            env.new_string_array(&names)
        })
        // Classes can still use the file, so it stays until the runtime ends.
        .method("closeDexFile", "(Ljava/lang/Object;)Z", |_: &Env, _: Ref| true)
        .method("getStaticSizeOfDexFile", "(Ljava/lang/Object;)J", |env: &Env, cookie: Ref| {
            Ok(env.cookie_files(cookie)?.iter().map(|f| f.dex.file_size() as i64).sum::<i64>())
        })
        .method("isBackedByOatFile", "(Ljava/lang/Object;)Z", |_: &Env, _: Ref| false)
        .method("isDexOptNeeded", "(Ljava/lang/String;)Z", |_: &Env, _: Ref| false)
        .method(
            "getDexOptNeeded",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZ)I",
            |_: &Env, _: Ref, _: Ref, _: Ref, _: Ref, _: bool, _: bool| 0,
        )
        .method("isReadOnlyJavaDclEnforced", "()Z", |_: &Env| false)
        .method("isValidCompilerFilter", "(Ljava/lang/String;)Z", filter)
        .method("isOptimizedCompilerFilter", "(Ljava/lang/String;)Z", |_: &Env, name: String| name.starts_with("sp") || name.starts_with("every"))
        .method("isVerifiedCompilerFilter", "(Ljava/lang/String;)Z", filter)
        .method("isProfileGuidedCompilerFilter", "(Ljava/lang/String;)Z", |_: &Env, name: String| name.ends_with("-profile"))
        .method("getNonProfileGuidedCompilerFilter", "(Ljava/lang/String;)Ljava/lang/String;", |_: &Env, name: String| {
            name.trim_end_matches("-profile").to_string()
        })
        .method("getSafeModeCompilerFilter", "(Ljava/lang/String;)Ljava/lang/String;", |_: &Env, _: String| "verify")
        .method("getDexFileStatus", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", |_: &Env, _: Ref, _: Ref| "run-from-apk")
        .method("setTrusted", "(Ljava/lang/Object;)V", |_: &Env, _: Ref| ())
        .method("verifyInBackgroundNative", "(Ljava/lang/Object;Ljava/lang/ClassLoader;)V", |_: &Env, _: Ref, _: Ref| ());
}

/// Makes the `long[]` that stands for opened files. The first number belongs to compiled code, which is never there.
fn cookie(env: &Env, files: Vec<DexFile>) -> Result<Ref, Thrown> {
    let mut numbers = vec![0i64];
    for f in files {
        let Some(file) = env.vm().add_dex_file(f) else {
            return Err(env.throw("java/lang/OutOfMemoryError", "too many DEX files"));
        };
        numbers.push(file.number().into());
    }
    env.new_array_from(&numbers)
}

/// The bytes of a file. One of the host is mapped, because an APK can have hundreds of megabytes.
fn map_file(env: &Env, path: &str) -> Option<Arc<bareapk_mem::MappedFile>> {
    let mapped = env.vm().os().host_path(path).and_then(|p| bareapk_mem::MappedFile::open(p).ok());
    mapped.map(Arc::new)
}

/// An entry of an archive: in place when it is stored, else from the store for unpacked files.
fn code_of(
    file: &Arc<bareapk_mem::MappedFile>,
    name: &str,
    entry: &super::zip::Entry<'_>,
) -> Result<Bytes, super::zip::ZipError> {
    let stored = entry.stored(file)?;
    let start = stored.as_ptr() as usize - file.as_ptr() as usize;
    if entry.method == 0 && start.is_multiple_of(4) {
        return Ok(Bytes::Part(file.clone(), start..start + stored.len()));
    }
    let unpack = || entry.contents(file).map(std::borrow::Cow::into_owned);
    let unpacked = bareapk_mem::unpacked(name, entry.crc, entry.size as usize, unpack)?;
    // Memory of the allocator starts at a multiple of 8 when it has this size, but only a copy promises it.
    Ok(match unpacked {
        bareapk_mem::Unpacked::Memory(bytes) => Bytes::copy(&bytes),
        file => Bytes::Unpacked(file),
    })
}

fn open_file(env: &Env, path: &str) -> Result<Ref, Thrown> {
    let open = || -> Result<Vec<DexFile>, String> {
        let Some(file) = map_file(env, path) else {
            // It is not on the host, such as a file in memory, or it cannot be opened, and then reading tells why.
            let bytes = env.blocking(|| super::posix::read_file(env.vm().os(), path));
            return open_bytes(&bytes.map_err(|e| e.message())?, path);
        };
        if file.starts_with(b"dex\n") {
            let len = file.len();
            return DexFile::open(Bytes::Part(file, 0..len), path).map_err(|e| e.to_string());
        }
        open_archive(&file, path, |name, entry| code_of(&file, name, entry))
    };
    match open() {
        Ok(files) => cookie(env, files),
        Err(e) => {
            let text = format!("Failed to open dex files from {path} because: {e}");
            Err(env.throw_io(&text))
        }
    }
}

fn open_bytes(bytes: &[u8], path: &str) -> Result<Vec<DexFile>, String> {
    if bytes.starts_with(b"dex\n") {
        return DexFile::open(Bytes::copy(bytes), path).map_err(|e| e.to_string());
    }
    open_archive(bytes, path, |_, entry| entry.contents(bytes).map(|data| Bytes::copy(&data)))
}

/// Opens each DEX file of an APK. `read` gives the bytes of an entry.
fn open_archive(
    archive: &[u8],
    path: &str,
    read: impl Fn(&str, &super::zip::Entry<'_>) -> Result<Bytes, super::zip::ZipError>,
) -> Result<Vec<DexFile>, String> {
    let zip = super::zip::Directory::read(archive).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    for i in 1.. {
        let name = if i == 1 { "classes.dex".to_string() } else { format!("classes{i}.dex") };
        let found = zip.find(archive, name.as_bytes()).and_then(|n| zip.entry(archive, n));
        let Some(entry) = found else { break };
        let data = read(&name, &entry).map_err(|e| e.to_string())?;
        let location = if i == 1 { path.to_string() } else { format!("{path}!{name}") };
        files.extend(DexFile::open(data, &location).map_err(|e| e.to_string())?);
    }
    if files.is_empty() { Err("Entry not found".into()) } else { Ok(files) }
}

fn open_memory(
    env: &Env,
    buffers: Ref,
    arrays: Ref,
    starts: Ref,
    ends: Ref,
    _loader: Ref,
    _elements: Ref,
) -> Result<Ref, Thrown> {
    let mut files = Vec::new();
    let (starts, ends) = (env.read_array::<i32>(starts)?, env.read_array::<i32>(ends)?);
    let arrays = env.read_array::<Ref>(arrays)?;
    for (i, buffer) in env.read_array::<Ref>(buffers)?.into_iter().enumerate() {
        let (start, end) = (starts[i], ends[i]);
        let bytes: Vec<u8> = if arrays[i].is_null() {
            let address: i64 = env.field(buffer, "address")?;
            // SAFETY: a direct buffer has readable memory for the range between its position and its limit.
            unsafe {
                std::slice::from_raw_parts(
                    (address as usize + start as usize) as *const u8,
                    (end - start) as usize,
                )
            }
            .to_vec()
        } else {
            env.array_range::<i8>(arrays[i], start, end - start)?.iter().map(|b| b as u8).collect()
        };
        let made = DexFile::open(Bytes::copy(&bytes), "InMemoryDexFile")
            .map_err(|e| env.throw_io(&format!("Failed to open dex files from memory because: {e}")))?;
        files.extend(made);
    }
    cookie(env, files)
}
