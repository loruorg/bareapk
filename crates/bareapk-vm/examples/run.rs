//! Runs the `main` method of a class: `run --image DIR [--heap MB] [-Dkey=value] app.dex[:more.dex] Main [arguments]`.
//!
//! `--jit off` leaves all code to the interpreter, and `--jit all` compiles every method before its first call. `--jit-log`
//! prints what was compiled, and `--explain TEXT` also the machine code of methods whose name has the text. `--ahead FILE`
//! first makes the file with machine code for the platform and uses it.
//!
//! `--classes FILE` writes the names of the platform's classes that the program used. `--make-image LIST FOLDER` makes a start
//! image from such a list, and `--start-images FOLDER` uses it.
//!
//! With `--unwritten` it names the native methods that nobody has written in the DEX files of the image that follow:
//! `run --image DIR --unwritten core-oj core-libart`.

use std::process::ExitCode;
use std::sync::Arc;

use bareapk_os::{HostFolder, Mount, NetworkPolicy};
use bareapk_vm::{Env, Options, Ref, Registry, StartImages, Thrown, Vm};

const USAGE: &str = "usage: run --image DIR [--heap MB] [--jit off|on|all] [--jit-log] [--explain TEXT] [--ahead FILE] [--missing] [--classes FILE] [--start-images FOLDER] [--watch SECONDS] [--offline] [-Dkey=value] app.dex[:more.dex] Main [arguments]";

/// The compiler for `--jit`, or None for `off`.
fn compiler(mode: &str, log: bool, explain: Option<String>) -> Option<bareapk_jit::Options> {
    let mut options = match mode {
        "off" => return None,
        "all" => bareapk_jit::Options::eager(),
        _ => bareapk_jit::Options::default(),
    };
    options.explain = explain.is_some();
    if log || explain.is_some() {
        options.report = Some(Arc::new(move |r| {
            if log {
                eprintln!("compiled {r}");
            }
            if explain.as_ref().is_some_and(|e| r.method.contains(e)) {
                eprintln!("{r}\n{}", r.text);
            }
        }));
    }
    Some(options)
}

fn natives() -> Registry {
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    // The core libraries use these parts of the framework, whose natives are in another crate.
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    registry
        .class("android/util/Log")
        .method("isLoggable", "(Ljava/lang/String;I)Z", |_: &Env, _: Ref, level: i32| level > 3)
        .method(
            "println_native",
            "(IILjava/lang/String;Ljava/lang/String;)I",
            |_: &Env, _: i32, _: i32, tag: Option<String>, text: Option<String>| {
                eprintln!("{}: {}", tag.unwrap_or_default(), text.unwrap_or_default());
                0
            },
        );
    // Libraries of tests ask what device this is.
    let property = |env: &Env, name: &str| env.vm().os().property(name).filter(|value| !value.is_empty());
    registry
        .class("android/os/SystemProperties")
        .method(
            "native_get",
            "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            move |env: &Env, name: String, default: Option<String>| property(env, &name).or(default),
        )
        .method("native_get_int", "(Ljava/lang/String;I)I", move |env: &Env, name: String, default: i32| {
            property(env, &name).and_then(|value| value.parse().ok()).unwrap_or(default)
        })
        .method(
            "native_get_boolean",
            "(Ljava/lang/String;Z)Z",
            move |env: &Env, name: String, default: bool| {
                property(env, &name)
                    .map_or(default, |value| matches!(&value[..], "1" | "y" | "yes" | "on" | "true"))
            },
        );
    registry.class("android/util/StatsLog").method(
        "writeImpl",
        "([BII)V",
        |_: &Env, _: Ref, _: i32, _: i32| {},
    );
    registry
}

/// Makes a start image and prints what is not in it.
fn make_image(image: &str, list: &str, folder: &str) -> Result<(), Box<dyn std::error::Error>> {
    let list = std::fs::read_to_string(list)?;
    let mut options = Options::new(image, bareapk_vm::plain_os(image.as_ref(), Vec::new())?);
    options.start_images = Some(StartImages { folder: folder.into(), target: String::new() });
    let start = std::time::Instant::now();
    let made = bareapk_vm::image::make::make(&options, natives, &list, &[], None)?;
    let Some(made) = made else {
        println!("the image is there already");
        return Ok(());
    };
    for (class, why) in &made.refused {
        println!("{class}: {why}");
    }
    println!("{} classes, {} started, {} not started", made.classes, made.started, made.refused.len());
    println!("classes {}, tables {}, heap {} bytes", made.class_bytes, made.table_bytes, made.heap_bytes);
    println!("made {} in {:?}", made.file.display(), start.elapsed());
    Ok(())
}

/// Makes the machine code of the platform and lets the runtime use it.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
fn make_ahead(env: &Env, file: &str) -> Result<(), Box<dyn std::error::Error>> {
    use bareapk_jit::{ahead, profile};
    use bareapk_vm::compiled::ahead::Part;
    const KEY: [u8; 32] = [0; 32];
    let methods = profile::methods(env, Ref::NULL, profile::PLATFORM);
    let start = std::time::Instant::now();
    ahead::prepare(env, &methods);
    let prepared = start.elapsed();
    let made = ahead::make(env, Part::Platform, &methods, file.as_ref(), &KEY)?;
    env.vm().map_ahead(Part::Platform, file.as_ref(), &KEY, Some(made.name))?;
    env.vm().enter_ahead(Part::Platform);
    eprintln!(
        "{} methods, {} bytes of code, {prepared:?} to look things up, {:?} to compile",
        made.methods, made.code, made.time
    );
    made.refused.iter().for_each(|(m, why)| eprintln!("refused {}: {why}", m.full_name()));
    Ok(())
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
fn make_ahead(_: &Env, _: &str) -> Result<(), Box<dyn std::error::Error>> {
    Err("the compiler does not know this processor".into())
}

/// Prints the native methods without code in files of the boot class path.
fn list_unwritten(image: &str, names: Vec<String>) -> ExitCode {
    let work = || -> Result<(), Box<dyn std::error::Error>> {
        let env =
            Vm::start(Options::new(image, bareapk_vm::plain_os(image.as_ref(), Vec::new())?), natives())?;
        for name in names {
            let data = std::fs::read(format!("{image}/framework/{name}.dex"))?;
            for dex in bareapk_dex::Dex::parse_all(&data)? {
                for def in dex.class_defs() {
                    let name = dex.type_name(def.class)?.to_string();
                    let name = name.trim_start_matches('L').trim_end_matches(';').to_owned();
                    match env.find_class(&name) {
                        Ok(class) => Registry::missing(class).iter().for_each(|m| println!("{m}")),
                        Err(t) => println!("class {name}: {}", env.describe(env.catch(t))),
                    }
                }
            }
        }
        Ok(())
    };
    match work() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let mut image = std::env::var("BAREAPK_IMAGE").ok();
    let (mut heap, mut missing, mut check, mut stats, mut unwritten, mut properties) =
        (512, false, false, false, false, Vec::new());
    let mut watch: Option<u64> = None;
    let mut offline = false;
    let (mut classes, mut new_image, mut start_images) = (None, None, None);
    let (mut jit, mut jit_log, mut explain, mut ahead) = ("on".to_string(), false, None, None);
    let mut args = std::env::args().skip(1).peekable();
    while let Some(a) = args.next_if(|a| a.starts_with('-')) {
        match a.as_str() {
            "--image" => image = args.next(),
            "--heap" => heap = args.next().and_then(|v| v.parse().ok()).unwrap_or(heap),
            "--jit" => jit = args.next().unwrap_or_default(),
            "--jit-log" => jit_log = true,
            "--explain" => explain = args.next(),
            "--ahead" => ahead = args.next(),
            "--missing" => missing = true,
            "--offline" => offline = true,
            "--check" => check = true,
            "--stats" => stats = true,
            "--unwritten" => unwritten = true,
            "--classes" => classes = args.next(),
            "--make-image" => new_image = args.next(),
            "--start-images" => start_images = args.next(),
            "--watch" => watch = args.next().and_then(|v| v.parse().ok()),
            _ => match a.strip_prefix("-D").and_then(|p| p.split_once('=')) {
                Some((k, v)) => properties.push((k.to_string(), v.to_string())),
                None => {
                    eprintln!("error: no option `{a}`\n{USAGE}");
                    return ExitCode::FAILURE;
                }
            },
        }
    }
    if let (true, Some(image)) = (unwritten, &image) {
        return list_unwritten(image, args.collect());
    }
    if let (Some(list), Some(image)) = (&new_image, &image) {
        return match make_image(image, list, &args.next().unwrap_or_default()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let (Some(image), Some(path), Some(class)) = (image, args.next(), args.next()) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    // The folder of the first file appears at a fixed place, because guests cannot name paths of the host.
    let mut folders = Vec::new();
    let mut names = Vec::new();
    for (i, file) in path.split(':').map(std::path::Path::new).enumerate() {
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        let folder = folder.canonicalize().unwrap_or(folder.into());
        folders.push(Mount::host(format!("/data/app/{i}"), HostFolder::read_only(folder)));
        names.push(format!("/data/app/{i}/{name}"));
    }
    let path = names.join(":");
    let os = match bareapk_vm::plain_os(image.as_ref(), folders) {
        Ok(os) => os,
        Err(e) => {
            eprintln!("error: the files of {image} cannot be used: {}", e.message());
            return ExitCode::FAILURE;
        }
    };
    if offline {
        os.set_network_policy(NetworkPolicy::Off);
    }
    let mut options = Options::new(image, os);
    options.heap_max = heap << 20;
    options.properties = properties;
    options.class_path = path.clone();
    options.start_images =
        start_images.map(|folder| StartImages { folder: folder.into(), target: String::new() });
    let start = std::time::Instant::now();
    let env = match Vm::start(options, natives()) {
        Ok(env) => env,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(file) = ahead
        && let Err(e) = make_ahead(&env, &file)
    {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    if let Some(options) = compiler(&jit, jit_log, explain)
        && let Err(e) = bareapk_jit::install(env.vm(), options)
    {
        eprintln!("warning: no compiler: {e}");
    }
    if stats {
        let with = if env.vm().has_start_image() { " with a start image" } else { "" };
        eprintln!("started in {:?}{with}", start.elapsed());
    }
    if check {
        // Entries without a method, then methods of the core classes without an entry.
        let wrong = Registry::check(&env);
        wrong.iter().for_each(|w| println!("wrong: {w}"));
        return if wrong.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    if let Some(seconds) = watch {
        // Shows what the threads do when the program takes longer than this.
        let vm = env.vm().clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(seconds));
            eprintln!("{}", vm.describe_threads());
        });
    }
    let rest: Vec<String> = args.collect();
    let code = match run(&env, &path, &class.replace('.', "/"), &rest) {
        Ok(()) => 0,
        Err(t) => {
            let e = env.catch(t);
            eprintln!("Exception in thread \"main\" {}", env.describe(e));
            1
        }
    };
    env.vm().wait_for_threads(&env);
    if stats {
        eprintln!("ran for {:?}, {:?}", start.elapsed(), env.vm().gc_stats());
    }
    if let Some(file) = classes
        && let Err(e) = std::fs::write(&file, env.vm().used_classes())
    {
        eprintln!("error: cannot write {file}: {e}");
    }
    if missing {
        for (name, count) in env.vm().missing() {
            eprintln!("missing: {name} ({count} calls)");
        }
    }
    // Threads that are daemons end with the process, as in Java.
    std::process::exit(code);
}

fn run(env: &Env, path: &str, class: &str, args: &[String]) -> Result<(), Thrown> {
    let system: Ref =
        env.call_static("java/lang/ClassLoader", "getSystemClassLoader", "()Ljava/lang/ClassLoader;", ())?;
    let init = "(Ljava/lang/String;Ljava/lang/ClassLoader;)V";
    let parent: Ref = env.call(system, "getParent", "()Ljava/lang/ClassLoader;", ())?;
    let loader = env.new_object("dalvik/system/PathClassLoader", init, (env.new_string(path)?, parent))?;
    let thread: Ref = env.call_static("java/lang/Thread", "currentThread", "()Ljava/lang/Thread;", ())?;
    env.call::<()>(thread, "setContextClassLoader", "(Ljava/lang/ClassLoader;)V", (loader,))?;
    let class = env.find_class_in(loader, class)?;
    let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
    let args = env.new_string_array(args)?;
    env.invoke(main, Ref::NULL, (args,))
}
