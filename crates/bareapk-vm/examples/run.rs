//! Runs the `main` method of a class: `run --image DIR [--heap MB] [-Dkey=value] app.dex[:more.dex] Main [arguments]`.

use std::process::ExitCode;

use bareapk_os::{HostFolder, Mount};
use bareapk_vm::{Env, Options, Ref, Registry, Thrown, Vm};

const USAGE: &str =
    "usage: run --image DIR [--heap MB] [--missing] [-Dkey=value] app.dex[:more.dex] Main [arguments]";

fn main() -> ExitCode {
    let mut image = std::env::var("BAREAPK_IMAGE").ok();
    let (mut heap, mut missing, mut check, mut stats, mut properties) =
        (512, false, false, false, Vec::new());
    let mut args = std::env::args().skip(1).peekable();
    while let Some(a) = args.next_if(|a| a.starts_with('-')) {
        match a.as_str() {
            "--image" => image = args.next(),
            "--heap" => heap = args.next().and_then(|v| v.parse().ok()).unwrap_or(heap),
            "--missing" => missing = true,
            "--check" => check = true,
            "--stats" => stats = true,
            _ => match a.strip_prefix("-D").and_then(|p| p.split_once('=')) {
                Some((k, v)) => properties.push((k.to_string(), v.to_string())),
                None => {
                    eprintln!("error: no option `{a}`\n{USAGE}");
                    return ExitCode::FAILURE;
                }
            },
        }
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
    let mut options = Options::new(image, os);
    options.heap_max = heap << 20;
    options.properties = properties;
    options.class_path = path.clone();
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    // The core libraries ask the framework for this clock, whose natives are in another crate.
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    let start = std::time::Instant::now();
    let env = match Vm::start(options, registry) {
        Ok(env) => env,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if stats {
        eprintln!("started in {:?}", start.elapsed());
    }
    if check {
        // Entries without a method, then methods of the core classes without an entry.
        let wrong = Registry::check(&env);
        wrong.iter().for_each(|w| println!("wrong: {w}"));
        return if wrong.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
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
