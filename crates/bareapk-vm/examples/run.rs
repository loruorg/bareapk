//! Runs the `main` method of a class: `run --image DIR [--heap MB] [-Dkey=value] app.dex[:more.dex] Main [arguments]`.

use std::process::ExitCode;

use bareapk_vm::{Env, Options, Ref, Registry, Thrown, Vm};

const USAGE: &str = "usage: run --image DIR [--heap MB] [--missing] [-Dkey=value] app.dex[:more.dex] Main [arguments]";

fn main() -> ExitCode {
    let mut image = std::env::var("BAREAPK_IMAGE").ok();
    let (mut heap, mut missing, mut stats, mut properties) = (512, false, false, Vec::new());
    let mut args = std::env::args().skip(1).peekable();
    while let Some(a) = args.next_if(|a| a.starts_with('-')) {
        match a.as_str() {
            "--image" => image = args.next(),
            "--heap" => heap = args.next().and_then(|v| v.parse().ok()).unwrap_or(heap),
            "--missing" => missing = true,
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
    let mut options = Options::new(image);
    options.heap_max = heap << 20;
    options.properties = properties;
    options.class_path = path.clone();
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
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
    let rest: Vec<String> = args.collect();
    let code = match run(&env, &path, &class.replace('.', "/"), &rest) {
        Ok(()) => 0,
        Err(t) => {
            env.report_uncaught(t);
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
    let system: Ref = env.call_static("java/lang/ClassLoader", "getSystemClassLoader", "()Ljava/lang/ClassLoader;", ())?;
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
