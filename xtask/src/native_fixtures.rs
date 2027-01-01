//! Guest programs in C and C++, built with the NDK for each processor type of guests.
//!
//! Each file `tests/fixtures/native/name.c` or `name.cpp` becomes a program, and `plugin.cpp` a library. The result goes to
//! `target/fixtures/native`, and for the other types to `native-x86_64` and `native-armeabi-v7a` beside it. `name-static` is
//! the same program without a dynamic linker, for `qemu-aarch64`, `qemu-arm` or a computer with this processor. What that
//! prints is in `name.expected` beside the source, or in `name.<type>.expected` where the types differ.
//!
//! `tests/fixtures/jni` has a Java program with its library. `target/fixtures/jni` gets both.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::java_fixtures::{Tools, execute, make_dex};

fn compiler() -> Result<PathBuf, String> {
    let ndk = match std::env::var_os("ANDROID_NDK_HOME") {
        Some(p) => PathBuf::from(p),
        None => {
            let sdk = std::env::var_os("ANDROID_HOME")
                .ok_or("ANDROID_HOME is not set. It names an Android SDK that has an NDK")?;
            let all = std::fs::read_dir(Path::new(&sdk).join("ndk"))
                .map_err(|e| format!("no NDK in the SDK: {e}"))?;
            all.filter_map(|e| Some(e.ok()?.path())).max().ok_or("the folder `ndk` of the SDK is empty")?
        }
    };
    let hosts = ndk.join("toolchains/llvm/prebuilt");
    let host = std::fs::read_dir(&hosts)
        .map_err(|e| format!("{}: {e}", hosts.display()))?
        .find_map(|e| Some(e.ok()?.path()))
        .ok_or_else(|| format!("{} is empty", hosts.display()))?;
    Ok(host.join("bin"))
}

/// The compiler for a processor type and a version of Android. On Windows, the NDK has scripts in their place.
fn clang(bin: &Path, name: &str) -> Command {
    Command::new(bin.join(if cfg!(windows) { format!("{name}.cmd") } else { name.to_owned() }))
}

/// The compiler of the NDK for shaders. It writes the numbers of a shader as a list for C.
fn shader_compiler(bin: &Path, ndk: &Path) -> Option<PathBuf> {
    // Its folder has the name of the system, as that of the compilers.
    let host = bin.parent()?.file_name()?;
    Some(ndk.join("shader-tools").join(host).join("glslc"))
}

/// Makes the library of an app from all files of a folder, with the glue code for `NativeActivity` that the NDK has. A shader
/// `name.vert` or `name.frag` becomes `name.vert.inc` in `made`, for the C code.
pub fn app_library(
    folder: &Path,
    made: &Path,
    library: &Path,
    abi: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let kind = KINDS.iter().find(|k| k.abi == abi).ok_or("there is no compiler for this processor type")?;
    let bin = compiler()?;
    let ndk = bin.ancestors().nth(5).ok_or("the NDK has another form")?;
    let glue = ndk.join("sources/android/native_app_glue");
    let mut clang = clang(&bin, &format!("{}29-clang", kind.compiler));
    clang
        .args(["-O2", "-g1", "-Wall", "-Wextra", "-Wno-unused-parameter", "-shared", "-fPIC", "-I"])
        .arg(&glue);
    clang.args(["-Wl,-z,max-page-size=16384", "-Wl,--as-needed", "-u", "ANativeActivity_onCreate"]);
    clang.arg("-I").arg(made).arg("-o").arg(library).arg(glue.join("android_native_app_glue.c"));
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        let end = path.extension().and_then(|e| e.to_str());
        if end == Some("c") {
            clang.arg(path);
        } else if let Some(end @ ("vert" | "frag")) = end {
            let glslc = shader_compiler(&bin, ndk).ok_or("the NDK has another form")?;
            let list = made.join(path.with_extension(format!("{end}.inc")).file_name().unwrap_or_default());
            execute(Command::new(glslc).args(["-O", "-mfmt=c", "-o"]).arg(list).arg(&path))?;
        }
    }
    let sound_and_media = ["-laaudio", "-lOpenSLES", "-lmediandk"];
    let graphics = ["-lvulkan", "-lEGL", "-lGLESv2"];
    execute(clang.args(["-landroid", "-llog", "-lm"]).args(sound_and_media).args(graphics))?;
    Ok(())
}

/// A processor type: its name on Android, the first part of the names of the compilers, the folder in the NDK with its
/// libraries, and options.
struct Kind {
    abi: &'static str,
    compiler: &'static str,
    folder: &'static str,
    options: &'static [&'static str],
}

const KINDS: [Kind; 3] = [
    Kind {
        abi: "arm64-v8a",
        compiler: "aarch64-linux-android",
        folder: "aarch64-linux-android",
        options: &["-march=armv8.2-a+crypto+crc+dotprod", "-moutline-atomics"],
    },
    Kind {
        abi: "x86_64",
        compiler: "x86_64-linux-android",
        folder: "x86_64-linux-android",
        options: &["-maes"],
    },
    Kind {
        abi: "armeabi-v7a",
        compiler: "armv7a-linux-androideabi",
        folder: "arm-linux-androideabi",
        options: &["-mfpu=neon-vfpv4"],
    },
];

/// Programs with instructions that only arm64 has.
const ARM64_ONLY: [&str; 2] = ["neon", "crypto"];

pub fn run(names: &[String]) -> Result<(), String> {
    for kind in &KINDS {
        run_kind(kind, names)?;
    }
    Ok(())
}

fn run_kind(kind: &Kind, names: &[String]) -> Result<(), String> {
    let main = kind.abi == "arm64-v8a";
    let suffix = if main { String::new() } else { format!("-{}", kind.abi) };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join(format!("fixtures/native{suffix}"));
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let bin = compiler()?;
    let folder = root.join("tests/fixtures/native");
    let mut sources: Vec<PathBuf> = std::fs::read_dir(&folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "c" || e == "cpp"))
        .collect();
    sources.sort();
    let mut jobs = vec![];
    for source in &sources {
        let name = source.file_stem().and_then(|s| s.to_str()).ok_or("a file name is not text")?;
        let other = !main && ARM64_ONLY.contains(&name) || name == "arm32" && kind.abi != "armeabi-v7a";
        if (!names.is_empty() && !names.iter().any(|n| n == name)) || other {
            continue;
        }
        let cxx = source.extension().is_some_and(|e| e == "cpp");
        let compile = |output: &str, more: &[&str]| {
            // From API 29 on the linker knows thread-local storage, before that the compiler imitates it. Both must work.
            let modern = more.contains(&"-static") || matches!(name, "threads" | "loader" | "plugin");
            // The C library of 32-bit Arm is that of Android 7.
            let level = match kind.abi {
                "armeabi-v7a" if !more.contains(&"-static") => 24,
                _ if modern => 34,
                _ => 28,
            };
            let language = if cxx { "++" } else { "" };
            let mut c = clang(&bin, &format!("{}{level}-clang{language}", kind.compiler));
            c.args(["-O2", "-g1", "-Wall"]).args(kind.options);
            if kind.abi == "armeabi-v7a" {
                // Both instruction sets of 32-bit Arm. Apps have mostly the second one.
                c.arg(if matches!(name, "basic" | "floats" | "bench" | "arm32") {
                    "-marm"
                } else {
                    "-mthumb"
                });
            }
            c.args(more).arg(source).arg("-o").arg(out.join(output));
            if !cxx {
                c.arg("-lm");
            }
            c
        };
        if name == "plugin" {
            // The C++ library of the program, so that types are the same on both sides.
            jobs.push(compile("libplugin.so", &["-shared", "-fPIC"]));
            continue;
        }
        if name == "loader" {
            jobs.push(compile(name, &["-rdynamic"]));
            continue;
        }
        let library: &[&str] = if cxx { &["-static-libstdc++"] } else { &[] };
        jobs.push(compile(name, library));
        jobs.push(compile(&format!("{name}-static"), &["-static"]));
    }
    // The shared C++ library of the NDK, for the programs that load others.
    let shared = bin.with_file_name("sysroot").join("usr/lib").join(kind.folder).join("libc++_shared.so");
    std::fs::copy(&shared, out.join("libc++_shared.so")).map_err(|e| format!("{}: {e}", shared.display()))?;
    let children: Vec<_> = jobs.iter_mut().map(|c| (format!("{c:?}"), c.output())).collect();
    for (text, result) in children {
        let r = result.map_err(|e| format!("{text}: {e}"))?;
        if !r.status.success() {
            return Err(format!("{text}\n{}", String::from_utf8_lossy(&r.stderr)));
        }
    }
    println!("{} files in {}", jobs.len(), out.display());
    if names.is_empty() || names.iter().any(|n| n == "jni") {
        let out = target.join(format!("fixtures/jni{suffix}"));
        build_jni(kind, root, &out, &bin).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The library of `Jni.java` for the guest, and its classes. `Jni.expected` is what the JVM of a computer prints with the same
/// library: `java -Djava.library.path=... Jni`. Its last line comes from a phone, because no other JVM knows `@CriticalNative`.
fn build_jni(
    kind: &Kind,
    root: &Path,
    out: &Path,
    bin: &Path,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let folder = root.join("tests/fixtures/jni");
    let classes = out.join("classes");
    std::fs::create_dir_all(&classes)?;
    let level = if kind.abi == "armeabi-v7a" { 24 } else { 28 };
    let mut clang = clang(bin, &format!("{}{level}-clang", kind.compiler));
    clang.args(["-O2", "-g1", "-Wall", "-Wextra", "-shared", "-fPIC", "-Wl,-soname,libjnifixture.so", "-o"]);
    execute(clang.arg(out.join("libjnifixture.so")).arg(folder.join("jni.c")))?;
    let tools = Tools::find()?;
    let mut javac = Command::new(tools.java.join("javac"));
    javac.args(["-nowarn", "-g", "--release", "17", "-encoding", "UTF-8", "-d"]);
    execute(javac.arg(&classes).args(["Jni.java", "CriticalNative.java"].map(|f| folder.join(f))))?;
    make_dex(&tools, &classes, out)?;
    println!("a library and its classes in {}", out.display());
    Ok(())
}
