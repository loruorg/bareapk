//! `dalvik.system`: facts about the runtime, and DEX files that apps open.

use std::sync::atomic::Ordering::*;

use bareapk_os::{Os, abi::CLOCK_THREAD_CPUTIME_ID};

use crate::class::dexfile::DexFile;
use crate::class::loader::descriptor_of;
use crate::class::unpacked;
use crate::class::{Class, dotted};
use crate::mem::collect::Extent;
use crate::object::{Ref, array_data, shift_of};
use crate::{Env, Registry, Thrown, Vm};

/// A class of the platform for a loader without a parent, which has nobody else to ask for it.
fn of_platform(env: &Env, loader: Ref, descriptor: &[u8]) -> Result<Option<&'static Class>, Thrown> {
    if loader.is_null() {
        return Ok(None);
    }
    let has_files =
        || Ok(env.is_instance(loader, env.find_class_static("dalvik/system/BaseDexClassLoader")?));
    if !env.field::<Ref>(loader, "parent")?.is_null() || !has_files()? {
        return Ok(None);
    }
    // After an error the loader looks into its own files, and the caller hears of what they have.
    Ok(env.load(env.vm().boot_loader(), descriptor).unwrap_or_else(|thrown| {
        env.catch(thrown);
        None
    }))
}

pub(super) fn register(reg: &mut Registry) {
    vm_runtime(reg);
    vm_debug(reg);
    dex_files(reg);
    reg.class("java/lang/VMClassLoader").method(
        "findLoadedClass",
        "(Ljava/lang/ClassLoader;Ljava/lang/String;)Ljava/lang/Class;",
        |env: &Env, loader: Ref, name: String| {
            let descriptor = descriptor_of(&name.replace('.', "/"));
            let class = match env.loader_of_object(loader)?.known(&descriptor) {
                None => of_platform(env, loader, &descriptor)?,
                known => known,
            };
            Ok(class.map(Class::object))
        },
    );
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
    for name in ["clampGrowthLimit", "notifyStartupCompleted", "preloadDexCaches", "startHeapTaskProcessor"] {
        c.method(name, "()V", nothing);
    }
    // The app asks for a large heap.
    c.method("clearGrowthLimit", "()V", |env: &Env, _: Ref| {
        env.vm().heap().set_max(env.vm().options.heap_max)
    });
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
    // The watchdog ends an app whose finalizer takes longer. A phone gives it 10 s, but no other program takes its processor away
    // for that long.
    .method("getFinalizerTimeoutMs", "()J", |_: &Env, _: Ref| 60_000i64)
    .method("getTargetHeapUtilization", "()F", |_: &Env, _: Ref| 0.75f32)
    .method("nativeSetTargetHeapUtilization", "(F)V", |_: &Env, _: Ref, _: f32| ())
    .method("is64Bit", "()Z", |env: &Env, _: Ref| is_wide(env.vm().os()))
    .method("isCheckJniEnabled", "()Z", |_: &Env, _: Ref| false)
    .method("isJavaDebuggable", "()Z", |_: &Env, _: Ref| false)
    .method("isNativeDebuggable", "()Z", |_: &Env, _: Ref| false)
    .method("newNonMovableArray", "(Ljava/lang/Class;I)Ljava/lang/Object;", new_array)
    .method("newUnpaddedArray", "(Ljava/lang/Class;I)Ljava/lang/Object;", new_array)
    .method("notifyNativeAllocationsInternal", "()V", |env: &Env, _: Ref| env.collect_if_due())
    .method("registerNativeAllocation", "(J)V", |env: &Env, _: Ref, bytes: i64| {
        env.vm().heap().register_native(usize::try_from(bytes).unwrap_or(0));
        env.collect_if_due();
    })
    .method("registerNativeFree", "(J)V", |env: &Env, _: Ref, bytes: i64| {
        env.vm().heap().free_native(usize::try_from(bytes).unwrap_or(0));
    })
    .method("properties", "()[Ljava/lang/String;", |env: &Env, _: Ref| {
        let all: Vec<String> = env.vm().options.properties.iter().map(|(k, v)| format!("{k}={v}")).collect();
        env.new_string_array(&all)
    })
    .method("requestConcurrentGC", "()V", |env: &Env, _: Ref| env.collect_garbage())
    .method("requestHeapTrim", "()V", |env: &Env, _: Ref| env.blocking(|| env.vm().trim_heap()))
    .method("trimHeap", "()V", |env: &Env, _: Ref| env.blocking(|| env.vm().trim_heap()))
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
            self.vm().collect(self, Extent::Young, Some(self.vm().gc_count()));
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

/// True for a session with 64-bit code of the app.
pub(crate) fn is_wide(os: &Os) -> bool {
    os.uname().machine != "armv8l"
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
    c.method("isDebuggerConnected", "()Z", |env: &Env| env.vm().has_debugger())
        .method("isDebuggingEnabled", "()Z", |_: &Env| true)
        .method("lastDebuggerActivity", "()J", |env: &Env| env.vm().debugger_rests())
        .method("getLoadedClassCount", "()I", |env: &Env| env.vm().classes().len() as i32)
        .method("getVmFeatureList", "()[Ljava/lang/String;", |env: &Env| env.new_string_array::<&str>(&[]))
        .method("getMethodTracingMode", "()I", |env: &Env| env.trace_mode())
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
            runtime_stats(env).get(id as usize).cloned().flatten()
        })
        .method("getRuntimeStatsInternal", "()[Ljava/lang/String;", |env: &Env| {
            let stats = runtime_stats(env);
            let out = env.new_object_array(env.vm().known().string, stats.len())?;
            for (n, value) in stats.iter().enumerate() {
                if let Some(value) = value {
                    let text = env.new_string(value)?;
                    env.elements::<Ref>(out)?.set(n, text);
                }
            }
            Ok::<_, Thrown>(out)
        })
        .method("threadCpuTimeNanos", "()J", |env: &Env| {
            env.vm().os().clock_gettime(CLOCK_THREAD_CPUTIME_ID).unwrap_or(-1)
        })
        .method("dumpHprofData", "(Ljava/lang/String;I)V", dump_heap);
    super::traces::register(reg);
    super::alloc_counts::register(reg);
}

/// `fd` counts if it is not negative, and the file belongs to the caller then.
fn dump_heap(env: &Env, path: String, fd: i32) -> Result<(), Thrown> {
    let os = env.vm().os().clone();
    let failed = |text: String| env.throw_io(&format!("{path}: {text}"));
    let own = if fd < 0 { Some(super::traces::create(env, &path)?) } else { None };
    let to = crate::hprof::ToDescriptor { os: &os, fd: own.unwrap_or(fd) };
    let done = env.dump_heap(os.wall_millis() as u64, std::io::BufWriter::with_capacity(1 << 20, to));
    let closed = own.map_or(Ok(()), |fd| os.close(fd));
    done.map_err(|e| failed(e.to_string()))?;
    closed.map_err(|e| failed(e.message().to_string()))
}

/// In the order of the numbers that `VMDebug` has for them. Null for what nobody counts here.
fn runtime_stats(env: &Env) -> [Option<String>; 11] {
    let s = env.vm().gc_stats();
    let heap = env.vm().heap();
    let (allocated, live) = (heap.handed_out(), heap.used() as u64);
    let number = |v: u64| Some(v.to_string());
    let (count, time) = (number(s.count), number(s.paused_us / 1000));
    [
        count.clone(),
        time.clone(),
        number(allocated),
        number(allocated.saturating_sub(live)),
        // Each one makes the app wait.
        count,
        time.clone(),
        // How many there were in each 10 seconds.
        None,
        None,
        // Allocated objects.
        None,
        // Threads that need memory wait for as long as a collection takes.
        time,
        // Those before an error about missing memory.
        None,
    ]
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
fn cookie(env: &Env, files: &[&'static DexFile]) -> Result<Ref, Thrown> {
    let numbers: Vec<i64> = [0].into_iter().chain(files.iter().map(|f| f.number().into())).collect();
    env.new_array_from(&numbers)
}

fn add_files(env: &Env, files: Vec<DexFile>) -> Result<Vec<&'static DexFile>, Thrown> {
    let added: Option<Vec<_>> = files.into_iter().map(|f| env.vm().add_dex_file(f)).collect();
    added.ok_or_else(|| env.throw("java/lang/OutOfMemoryError", "too many DEX files"))
}

/// Bytes that no file of the host has as they are.
fn copy_to_range(env: &Env, bytes: &[u8]) -> std::io::Result<&'static [u8]> {
    env.vm().space().add_bytes(bytes.len(), |to| {
        to.copy_from_slice(bytes);
        Ok(())
    })
}

/// The file of the host with a DEX file, and where it starts there.
type Source = (std::path::PathBuf, u64);
/// A DEX file in the range, with its source if it is a part of a file.
type Placed = (&'static [u8], Option<Source>);
/// The DEX files that an app has opened by one path.
type Opened = Vec<(DexFile, Option<Source>)>;

/// What apps see of the DEX file with this number in an archive.
fn location_of(path: &str, number: usize) -> String {
    if number == 1 { path.to_owned() } else { format!("{path}!classes{number}.dex") }
}

/// A JAR of the system. The host has its DEX files as they are, so they are mapped and nobody reads the archive.
fn open_parts(env: &Env, path: &str, parts: &[std::path::PathBuf]) -> Result<Opened, String> {
    let space = env.vm().space();
    let mut files = Vec::new();
    for (part, number) in parts.iter().zip(1..) {
        let data = env.disk(|_| {
            let file = std::fs::File::open(part)?;
            let len = usize::try_from(file.metadata()?.len()).map_err(std::io::Error::other)?;
            space.add_file(&file, 0, len)
        });
        let data = data.map_err(|e| e.to_string())?;
        let found = DexFile::open(space, data, &location_of(path, number)).map_err(|e| e.to_string())?;
        files.extend(found.into_iter().map(|file| (file, None)));
    }
    Ok(files)
}

fn open_file(env: &Env, path: &str) -> Result<Ref, Thrown> {
    let vm = env.vm();
    // Only the archive of an installed app cannot change while the profile exists.
    let is_app = path.starts_with("/data/app/");
    let open = || -> Result<Opened, String> {
        // Files of the host are mapped, and only the parts that are used become memory. Others exist only inside of the
        // session.
        let (on_host, host, parts) = env.disk(|os| {
            let on_host = os.host_path(path);
            let file = on_host.as_ref().and_then(|p| std::fs::File::open(p).ok());
            let parts = if on_host.is_none() { os.host_parts(path) } else { Vec::new() };
            (on_host, file, parts)
        });
        if !parts.is_empty() {
            return open_parts(env, path, &parts);
        }
        let mapped = match &host {
            // Installed apps and files of the image do not change while they are open.
            Some(f) => Some(bareapk_mem::MappedFile::of(f).map_err(|e| e.to_string())?),
            None => None,
        };
        let read = match &mapped {
            Some(_) => Vec::new(),
            None => env.blocking(|| super::posix::read_file(vm.os(), path)).map_err(|e| e.message())?,
        };
        let all: &[u8] = mapped.as_deref().unwrap_or(&read);
        // A part of the file at its place in the range.
        let place = |part: &[u8]| -> std::io::Result<Placed> {
            let offset = part.as_ptr().addr() - all.as_ptr().addr();
            // The format wants multiples of four, which an archive does not promise.
            match on_host.as_ref().zip(host.as_ref()).filter(|_| offset.is_multiple_of(4)) {
                Some((p, f)) => {
                    let data = vm.space().add_file(f, offset as u64, part.len())?;
                    Ok((data, Some((p.clone(), offset as u64))))
                }
                None => Ok((copy_to_range(env, part)?, None)),
            }
        };
        let parse = |(data, source): Placed, location: &str| {
            let files = DexFile::open(vm.space(), data, location).map_err(|e| e.to_string())?;
            let source = source.filter(|_| files.len() == 1);
            Ok::<_, String>(files.into_iter().map(move |f| (f, source.clone())))
        };
        if all.starts_with(b"dex\n") {
            return Ok(parse(place(all).map_err(|e| e.to_string())?, path)?.collect());
        }
        let zip = super::zip::Directory::read(all).map_err(|e| e.to_string())?;
        let mut files = Vec::new();
        for i in 1.. {
            let name = if i == 1 { "classes.dex".to_string() } else { format!("classes{i}.dex") };
            let found = zip.find(all, name.as_bytes()).and_then(|n| zip.entry(all, n));
            let Some(entry) = found else { break };
            let data = if entry.method == 0 {
                place(entry.stored(all).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?
            } else {
                let size = usize::try_from(entry.size).map_err(|e| e.to_string())?;
                let fill =
                    |to: &mut [u8]| entry.unpack(all, to).map_err(|e| std::io::Error::other(e.to_string()));
                let folder = vm.options.unpacked_dex.as_ref().filter(|_| is_app);
                let kept = folder.zip(host.as_ref()).map(|(folder, archive)| {
                    let checksum = entry.crc;
                    let name = unpacked::Name { archive, entry: &name, checksum, size: entry.size };
                    let (file, path) = env.blocking(|| unpacked::open(folder, &name, fill))?;
                    Ok::<Placed, std::io::Error>((vm.space().add_file(&file, 0, size)?, Some((path, 0))))
                });
                match kept {
                    Some(Ok(data)) => data,
                    // A full disk is no reason not to start.
                    _ => (vm.space().add_bytes(size, fill).map_err(|e| e.to_string())?, None),
                }
            };
            files.extend(parse(data, &location_of(path, i))?);
        }
        if files.is_empty() { Err("Entry not found".into()) } else { Ok(files) }
    };
    match open() {
        Ok(files) => {
            let (files, sources): (Vec<_>, Vec<_>) = files.into_iter().unzip();
            let files = add_files(env, files)?;
            let sources: Option<Vec<Source>> = sources.into_iter().collect();
            if let Some(sources) = sources.filter(|_| is_app) {
                vm.open_app_image(&files, &sources);
            }
            cookie(env, &files)
        }
        Err(e) => {
            let text = format!("Failed to open dex files from {path} because: {e}");
            Err(env.throw_io(&text))
        }
    }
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
        let made = copy_to_range(env, &bytes)
            .map_err(|e| e.to_string())
            .and_then(|data| {
                DexFile::open(env.vm().space(), data, "InMemoryDexFile").map_err(|e| e.to_string())
            })
            .map_err(|e| env.throw_io(&format!("Failed to open dex files from memory because: {e}")))?;
        files.extend(made);
    }
    cookie(env, &add_files(env, files)?)
}
