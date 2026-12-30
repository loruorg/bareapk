//! Guest programs in C and C++, built with the NDK for arm64.
//!
//! Each file `tests/fixtures/native/name.c` or `name.cpp` becomes a program, and `plugin.cpp` a library. The result goes to
//! `target/fixtures/native`. `name-static` is the same program without a dynamic linker, for `qemu-aarch64`. What that prints
//! is in `name.expected` beside the source.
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

/// Makes the library of an app from all files of a folder, with the glue code for `NativeActivity` that the NDK has.
pub fn app_library(folder: &Path, library: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let bin = compiler()?;
    let ndk = bin.ancestors().nth(5).ok_or("the NDK has another form")?;
    let glue = ndk.join("sources/android/native_app_glue");
    let mut clang = Command::new(bin.join("aarch64-linux-android29-clang"));
    clang
        .args(["-O2", "-g1", "-Wall", "-Wextra", "-Wno-unused-parameter", "-shared", "-fPIC", "-I"])
        .arg(&glue);
    clang.args(["-Wl,-z,max-page-size=16384", "-Wl,--as-needed", "-u", "ANativeActivity_onCreate"]);
    clang.arg("-o").arg(library).arg(glue.join("android_native_app_glue.c"));
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "c") {
            clang.arg(path);
        }
    }
    execute(clang.args(["-landroid", "-llog", "-laaudio", "-lOpenSLES", "-lm"]))?;
    Ok(())
}

pub fn run(names: &[String]) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join("fixtures/native");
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
        if !names.is_empty() && !names.iter().any(|n| n == name) {
            continue;
        }
        let cxx = source.extension().is_some_and(|e| e == "cpp");
        let compile = |output: &str, more: &[&str]| {
            // From API 29 on the linker knows thread-local storage, before that the compiler imitates it. Both must work.
            let modern = more.contains(&"-static") || matches!(name, "threads" | "loader" | "plugin");
            let (level, language) = (if modern { 34 } else { 28 }, if cxx { "++" } else { "" });
            let mut c = Command::new(bin.join(format!("aarch64-linux-android{level}-clang{language}")));
            c.args(["-O2", "-g1", "-Wall", "-march=armv8.2-a+crypto+crc+dotprod", "-moutline-atomics"]);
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
    let shared = bin.with_file_name("sysroot").join("usr/lib/aarch64-linux-android/libc++_shared.so");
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
        build_jni(root, &target.join("fixtures/jni"), &bin).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The library of `Jni.java` for the guest, and its classes. `Jni.expected` is what the JVM of a computer prints with the same
/// library: `java -Djava.library.path=... Jni`.
fn build_jni(root: &Path, out: &Path, bin: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let folder = root.join("tests/fixtures/jni");
    let classes = out.join("classes");
    std::fs::create_dir_all(&classes)?;
    let mut clang = Command::new(bin.join("aarch64-linux-android28-clang"));
    clang.args(["-O2", "-g1", "-Wall", "-Wextra", "-shared", "-fPIC", "-Wl,-soname,libjnifixture.so", "-o"]);
    execute(clang.arg(out.join("libjnifixture.so")).arg(folder.join("jni.c")))?;
    let tools = Tools::find()?;
    let mut javac = Command::new(tools.java.join("javac"));
    javac.args(["-nowarn", "-g", "--release", "17", "-encoding", "UTF-8", "-d"]);
    execute(javac.arg(&classes).arg(folder.join("Jni.java")))?;
    make_dex(&tools, &classes, out)?;
    println!("a library and its classes in {}", out.display());
    Ok(())
}
