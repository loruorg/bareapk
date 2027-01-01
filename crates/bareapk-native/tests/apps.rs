//! Loads the libraries of real apps out of their APKs and runs `JNI_OnLoad`.
//!
//! `BAREAPK_APKS` names a folder with APK files. None are in this repository. `APK=text` picks some by their name.

#[path = "common/session.rs"]
mod session;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bareapk_apk::native;
use bareapk_apk::zip::Archive;
use bareapk_native::{Jni, Setup};
use bareapk_os::Os;
use bareapk_vm::{Class, Env, Method, NativeCode, NativeLinker, Options, Ref, Registry, Thrown, Vm};
use session::APP;

const ABI: &str = "arm64-v8a";

/// Libraries of the app first, then what it would find in the platform classes, which other crates have.
struct Linker(Arc<Jni>);

impl NativeLinker for Linker {
    fn find(&self, env: &Env, method: &Method) -> Option<NativeCode> {
        self.0.find(env, method).or_else(|| {
            let name = method.full_name();
            eprintln!("native method of the platform: {name}");
            let is_property =
                name.starts_with("android.os.SystemProperties.native_get(Ljava/lang/String;Ljava");
            Some(NativeCode::raw(move |env, _, args| {
                if !is_property {
                    return Ok(0);
                }
                let key = env.string(Ref::from_offset(args[0]))?;
                match env.vm().os().property(&key) {
                    Some(v) => env.new_string(&v).map(|r| r.offset().into()),
                    None => Ok(args[1].into()),
                }
            }))
        })
    }

    fn load(&self, env: &Env, path: &str, loader: Ref, caller: Option<&Class>) -> Result<(), String> {
        self.0.load(env, path, loader, caller)
    }

    fn variable_changed(&self, env: &Env, name: &str, value: Option<&str>) {
        self.0.variable_changed(env, name, value);
    }

    fn free_with(&self, env: &Env, function: u64, object: u64) -> Option<Result<(), Thrown>> {
        self.0.free_with(env, function, object)
    }
}

/// Puts the libraries that are compressed in the APK into the folder of the app, as an installer does. Returns all names.
fn install(os: &Os, apk: &Path) -> Vec<String> {
    let archive = Archive::open(apk).unwrap();
    let all = native::libraries(&archive, ABI);
    for l in &all {
        if !archive.is_mappable(&l.entry, 4096).unwrap() {
            let content = archive.read(&l.entry).unwrap().to_vec();
            os.add_file(&format!("{APP}/lib/arm64/{}", l.name), content, 0o755).unwrap();
        }
    }
    all.iter().filter_map(|l| Some(l.name.strip_prefix("lib")?.strip_suffix(".so")?.to_owned())).collect()
}

fn load(env: &Env, loader: Ref, name: &str) -> Result<(), Thrown> {
    let runtime: Ref = env.call_static("java/lang/Runtime", "getRuntime", "()Ljava/lang/Runtime;", ())?;
    let name = env.new_string(name)?;
    env.call(runtime, "loadLibrary0", "(Ljava/lang/ClassLoader;Ljava/lang/String;)V", (loader, name))
}

/// True when a library that is missing in the APK is the reason. Then the library does not load on a phone either.
fn needs_other_app(text: &str, all: &[String]) -> bool {
    let missing =
        text.split("library \"lib").nth(1).and_then(|t| t.split(".so\" not found: needed by").next());
    missing
        .is_some_and(|m| !text.contains("/system/lib64/") && !m.contains(' ') && !all.iter().any(|n| n == m))
}

/// Returns one line for each library that did not load.
fn try_app(apk: &Path) -> Vec<String> {
    if native::libraries(&Archive::open(apk).unwrap(), ABI).is_empty() {
        return vec![];
    }
    let app = apk.file_stem().unwrap().to_string_lossy().into_owned();
    let Some((os, _folder)) = session::kernel(vec![("base.apk".into(), apk.to_owned())]) else {
        return vec![];
    };
    let device = [
        ("ro.product.cpu.abilist", ABI),
        ("ro.product.cpu.abilist64", ABI),
        ("ro.build.version.all_codenames", "REL"),
    ];
    for (key, value) in device {
        os.set_property(key, value).unwrap();
    }
    let names = install(&os, apk);
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    let env = Vm::start(Options::new(session::image().unwrap(), os.clone()), registry)
        .unwrap_or_else(|e| panic!("{e}"));
    let jni = Arc::new(Jni::new(env.vm(), Setup::default()));
    assert!(env.vm().set_native_linker(Linker(jni.clone())));
    let made = (|| -> Result<Ref, Thrown> {
        env.new_object(
            "dalvik/system/PathClassLoader",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/ClassLoader;)V",
            (
                env.new_string(&format!("{APP}/base.apk"))?,
                env.new_string(&format!("{APP}/lib/arm64:{APP}/base.apk!/lib/{ABI}"))?,
                Ref::NULL,
            ),
        )
    })();
    let loader = made.unwrap_or_else(|t| panic!("{app}: {}", env.describe(env.catch(t))));
    let (mut wrong, all) = (vec![], names.clone());
    for name in names {
        let begin = Instant::now();
        let result = load(&env, loader, &name);
        let time = begin.elapsed();
        match result {
            Ok(()) => eprintln!("{app}: lib{name}.so {time:.1?}"),
            Err(t) => {
                let text = env.describe(env.catch(t));
                if needs_other_app(&text, &all) {
                    eprintln!("{app}: lib{name}.so needs a library that the app does not have");
                    continue;
                }
                let text = text
                    .lines()
                    .filter(|l| !l.trim_start().starts_with("at java.lang.Runtime"))
                    .take(10)
                    .collect::<Vec<_>>()
                    .join("\n    ");
                wrong.push(format!("{app}: lib{name}.so: {text}"));
            }
        }
    }
    for (what, times) in jni.process().unwrap().missing() {
        eprintln!("{app}: missing {what} ({times})");
    }
    wrong
}

#[test]
fn libraries_of_real_apps_load() {
    let Some(folder) = std::env::var_os("BAREAPK_APKS") else {
        eprintln!("SKIPPED: set BAREAPK_APKS to a folder with APK files to run this test");
        return;
    };
    let pick = std::env::var("APK").unwrap_or_default();
    let mut all: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "apk") && p.to_string_lossy().contains(&pick))
        .collect();
    all.sort();
    let wrong: Vec<String> = all.iter().flat_map(|a| try_app(a)).collect();
    for w in &wrong {
        eprintln!("FAILED {w}");
    }
    assert!(wrong.is_empty(), "{} libraries did not load", wrong.len());
}
