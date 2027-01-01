//! Runs an app without a window and prints its log:
//! `app [--image DIR] [--seconds N] [--missing] [--picture FILE.png] [--use STEPS] [--keep] [--shell COMMAND]
//! [--methods FILE.txt] [--timing] [--hot] [--samples FILE] [--wakes TIME]
//! [--shared DIR] [--software] [--profile DIR] [--request JSON] [--network] app.apk`.
//!
//! `--classes FILE` writes the names of the platform's classes that the app used, and `--used-code FILE` where the code of the
//! methods lies that it called. `--make-image` makes the start image of the platform folder, from the built-in list or from
//! the list in the file that follows. `--survey` lists the natives that keep
//! classes of such a list out of the image, and `--no-image` starts without it.
//!
//! `--samples FILE` writes the stacks of all threads again and again in the first half of a second.
//! `--link` makes the image of the app for the next run with `--keep`.
//! `--jit-log` prints what is compiled and how long that takes.
//! `--list-code` writes the names of Java methods with machine code to `/tmp/perf-PID.map`, so that `perf` on Linux shows them.
//!
//! The app has no network without `--network`, so that repeated runs do not trouble the servers of others.
//! `--use` takes that many steps through the app, as a person would. `--keep` starts with the profile of the last run.
//! `--shell` runs a command line of the device after a second, and can be there more than once.
//! `--timing` prints the parts of the start after SECONDS and ends. `--hot` prints which Java code ran in it, and
//! `--hot-of WORD` who called the methods with WORD in their name.
//! `--wakes TIME` counts after SECONDS how often each thread wakes up in TIME seconds, on Linux.
//! `--shared` is `/sdcard/Computer`. `--software` draws OpenGL without the graphics card, and `--bars` shows the bars of the
//! system. `--vulkan FILE` is the library with Vulkan, for a Mac. `--request` sends a request to the session after its start, and can be there several times.
//! `--methods` writes how often each method of the platform ran, and leaves all code to the interpreter.

mod explore;
mod samples;
mod wakes;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, UNIX_EPOCH};

use bareapk_control::{
    Engine, EngineHost, Event, ExitReason, FrameView, Network, Orientation, Reply, Request, SessionOptions,
};
use bareapk_framework::{Addresses, App, Settings};

struct Terminal {
    start: Instant,
    ended: Mutex<Sender<ExitReason>>,
}

impl EngineHost for Terminal {
    fn event(&self, event: Event) {
        let ms = self.start.elapsed().as_millis();
        match event {
            Event::Log(line) => println!("{ms:>6} {}/{}: {}", line.level.letter(), line.tag, line.message),
            Event::Ended(reason) => {
                println!("{ms:>6} ended: {reason:?}");
                // The receiver is gone when the time was over before.
                let _ = self.ended.lock().map(|ended| ended.send(reason));
            }
            other => println!("{ms:>6} {other:?}"),
        }
    }

    fn present(&self, frame: FrameView<'_>) {
        let ms = self.start.elapsed().as_millis();
        println!("{ms:>6} frame {}x{}, changed {:?}", frame.width, frame.height, frame.damage);
    }
}

fn main() -> ExitCode {
    let mut image = std::env::var("BAREAPK_IMAGE").unwrap_or_default();
    let (mut seconds, mut missing, mut picture, mut apks) = (10, false, None, Vec::new());
    let (mut steps, mut keep, mut commands, mut methods) = (0, false, Vec::new(), None);
    let (mut timing, mut hot, mut hot_of, mut wakes) = (false, false, None, None);
    let (mut classes, mut used_code) = (None::<String>, None::<String>);
    let (mut make, mut survey, mut use_image) = (false, false, true);
    let (mut link, mut samples, mut lists_code, mut jit_log) = (false, None, false, false);
    let (mut shared, mut requests, mut folder, mut software) = (None, Vec::new(), None, false);
    let (mut bars, mut vulkan) = (false, None);
    let mut network = Network::Off;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--image" => image = args.next().unwrap_or_default(),
            "--seconds" => seconds = args.next().and_then(|v| v.parse().ok()).unwrap_or(seconds),
            "--missing" => missing = true,
            "--picture" => picture = args.next(),
            "--use" => steps = args.next().and_then(|v| v.parse().ok()).unwrap_or(steps),
            "--keep" => keep = true,
            "--shell" => commands.extend(args.next()),
            "--methods" => methods = args.next(),
            "--timing" => timing = true,
            "--hot" => hot = true,
            "--hot-of" => (hot, hot_of) = (true, args.next()),
            "--wakes" => wakes = args.next().and_then(|v| v.parse().ok()),
            "--classes" => classes = args.next(),
            "--used-code" => used_code = args.next(),
            "--make-image" => make = true,
            "--survey" => survey = true,
            "--link" => link = true,
            "--samples" => samples = args.next(),
            "--list-code" => lists_code = true,
            "--jit-log" => jit_log = true,
            "--no-image" => use_image = false,
            "--shared" => shared = args.next().map(std::path::PathBuf::from),
            "--request" => requests.extend(args.next()),
            "--software" => software = true,
            "--bars" => bars = true,
            "--vulkan" => vulkan = args.next().map(std::path::PathBuf::from),
            "--network" => network = Network::Host,
            "--offline" => network = Network::Off,
            "--profile" => folder = args.next().map(std::path::PathBuf::from),
            _ => apks.push(std::path::PathBuf::from(arg)),
        }
    }
    if survey {
        let list = apks.first().map(|file| std::fs::read_to_string(file).expect("the list can be read"));
        match bareapk_framework::survey_start_image(image.as_ref(), list.as_deref()) {
            Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
            Err(error) => eprintln!("error: {error}"),
        }
        return ExitCode::SUCCESS;
    }
    if make {
        return make_image(image.as_ref(), apks.first().map(|p| p.as_path()));
    }
    let Some(first) = apks.first().cloned().filter(|_| !image.is_empty()) else {
        eprintln!("usage: app --image DIR [--seconds N] [--missing] app.apk...");
        return ExitCode::FAILURE;
    };
    let name = first.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let usual = || std::env::temp_dir().join(format!("bareapk-profile-{name}"));
    let profile = folder.unwrap_or_else(usual);
    if !keep && profile.exists() {
        std::fs::remove_dir_all(&profile).expect("the profile of the last run can be removed");
    }
    let asked_at = UNIX_EPOCH.elapsed().ok().and_then(|t| u64::try_from(t.as_micros()).ok());
    let options = SessionOptions {
        apks,
        asked_at,
        shared_folder: shared,
        software_graphics: software,
        system_bars: bars,
        vulkan,
        network,
        ..SessionOptions::new(&image, first, profile)
    };
    let (tell, ended) = channel();
    let host = Arc::new(Terminal { start: Instant::now(), ended: Mutex::new(tell) });
    // The image has methods that are compiled, and classes that this app does not use.
    let is_survey = methods.is_some() || classes.is_some() || used_code.is_some();
    let mut settings = Settings { start_image: use_image && !is_survey, lists_code, ..Settings::default() };
    // A method inside of another one that is compiled does not count as called.
    if methods.is_some() || used_code.is_some() {
        settings.compiler = bareapk_jit::Options::count();
    }
    if jit_log {
        let start = Instant::now();
        settings.compiler.report =
            Some(Arc::new(move |r| println!("{:>6} compiled {r}", start.elapsed().as_millis())));
    }
    let engine = match App::with_settings(options, host, settings) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    if hot {
        match engine.runtime().sample_start(Duration::from_micros(500), Duration::from_secs(20)) {
            Ok(stacks) => {
                println!("services: {}", engine.runtime().services_made().join(" "));
                samples::print(&stacks, hot_of.as_deref());
            }
            Err(error) => println!("{error}"),
        }
    }
    if timing {
        let _ = ended.recv_timeout(Duration::from_secs(seconds));
        if let Ok((Reply::Stats(stats), _)) = engine.handle(Request::Stats) {
            for part in stats.start {
                println!(
                    "{:<12} {:>8.2} ms {:>8.2} ms cpu {:>7} faults",
                    part.name, part.ms, part.cpu_ms, part.page_faults
                );
            }
        }
        std::process::exit(0)
    }
    if let Some(time) = wakes {
        let _ = ended.recv_timeout(Duration::from_secs(seconds));
        wakes::print(Duration::from_secs(time));
        std::process::exit(0)
    }
    for request in requests {
        let answer = serde_json::from_str::<Request>(&request).map(|r| {
            // The app needs a moment until it can take one.
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                match engine.handle(r.clone()) {
                    Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                    answer => break answer,
                }
            }
        });
        match answer {
            Ok(Ok((reply, _))) => println!("{reply:?}"),
            Ok(Err(e)) => println!("the request failed: {e}"),
            Err(e) => println!("{request} is no request: {e}"),
        }
    }
    if !commands.is_empty() {
        std::thread::sleep(Duration::from_secs(1));
    }
    for command in commands {
        match engine.handle(Request::Shell { command: command.clone() }) {
            Ok((Reply::Shell { code, output }, _)) => println!("$ {command}\n{output}exit code {code}"),
            other => println!("$ {command}: {other:?}"),
        }
    }
    if let Some(file) = samples {
        write_samples(engine.runtime(), file);
    }
    let mut is_over = false;
    if steps > 0 {
        is_over = use_app(&engine, &ended, steps, picture.as_deref());
    }
    if !is_over {
        let _ = ended.recv_timeout(Duration::from_secs(seconds));
    }
    if let Some(file) = picture {
        let saved = engine
            .handle(Request::Screenshot { raw: false, hide_secure: false })
            .map(|(_, png)| std::fs::write(&file, png));
        println!("picture {file}: {saved:?}");
    }
    if let Some(file) = classes {
        let saved = std::fs::write(&file, engine.runtime().used_classes());
        println!("classes {file}: {saved:?}");
    }
    if let Some(file) = used_code {
        println!("code {file}: {:?}", std::fs::write(&file, engine.runtime().used_methods()));
    }
    if missing {
        for (name, count) in engine.runtime().missing() {
            println!("missing: {name} ({count})");
        }
    }
    if let Some(file) = methods {
        let [platform, _] = engine.runtime().noted_methods();
        println!("methods {file}: {:?}", std::fs::write(&file, platform));
    }
    println!("classes of the image of the app: {}", engine.runtime().app_classes_used());
    if link {
        let start = Instant::now();
        let runtime = engine.runtime();
        let made = runtime.plan_app_image().or_else(|| runtime.plan_more_code()).map(|(plan, to)| {
            bareapk_framework::make_app_image(image.as_ref(), &plan, &to, engine.runtime().addresses())
        });
        println!("image for the next session: {made:?} in {:?}", start.elapsed());
        if made.is_none() {
            println!("list of pages: {:?}", engine.runtime().keep_pages());
        }
    }
    // Threads of the app end with the process.
    std::process::exit(0)
}

/// Shows where the time of a start goes.
fn write_samples(runtime: bareapk_framework::Runtime, file: String) {
    const TIME: Duration = Duration::from_millis(500);
    const STEP: Duration = Duration::from_micros(300);
    std::thread::spawn(move || {
        let (start, mut all) = (Instant::now(), String::new());
        while start.elapsed() < TIME {
            all += &format!("=== {}\n{}", start.elapsed().as_micros(), runtime.threads());
            std::thread::sleep(STEP);
        }
        println!("samples {file}: {:?}", std::fs::write(&file, all));
    });
}

/// Makes the start image and prints which classes start later, and why.
fn make_image(platform: &std::path::Path, list: Option<&std::path::Path>) -> ExitCode {
    let list = list.map(|file| std::fs::read_to_string(file).expect("the list can be read"));
    let start = Instant::now();
    match bareapk_framework::make_start_image(platform, list.as_deref(), Addresses::Bits64) {
        Ok(None) => {
            println!("the image is there already");
            ExitCode::SUCCESS
        }
        Ok(Some(made)) => {
            for (class, why) in &made.refused {
                println!("{class}: {why}");
            }
            println!("{} classes, {} started, {} not", made.classes, made.started, made.refused.len());
            println!(
                "classes {}, tables {}, heap {} bytes",
                made.class_bytes, made.table_bytes, made.heap_bytes
            );
            println!("{} calls that each session does again", made.calls);
            println!("made {} in {:?}", made.file.display(), start.elapsed());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Takes steps through the app. Gives true if it has ended.
fn use_app(engine: &App, ended: &Receiver<ExitReason>, steps: usize, picture: Option<&str>) -> bool {
    let mut explorer = explore::Explorer::new(engine, picture.map(std::path::Path::new));
    let is_over = |millis: u64| ended.recv_timeout(Duration::from_millis(millis)).is_ok();
    explorer.wait(700, 15_000);
    explorer.picture("start");
    for i in 0..steps {
        if is_over(1) {
            return true;
        }
        let mut next = explorer.step();
        if next.is_none() {
            // It may still load something.
            if is_over(1500) {
                return true;
            }
            next = explorer.step().or_else(|| explorer.play());
        }
        let step = match next {
            Some(step) => step,
            // Nothing new is here, so one screen back there can be more.
            None if i + 1 < steps => explorer.back(),
            None => break,
        };
        match step {
            Ok(step) => println!("step {i}: {step}"),
            Err(e) => println!("step {i} failed: {e}"),
        }
        explorer.wait(250, 3000);
        explorer.picture("step");
    }
    for orientation in [Orientation::Landscape, Orientation::Portrait] {
        if is_over(1) {
            return true;
        }
        match explorer.turn(orientation) {
            Ok(step) => println!("{step}"),
            Err(e) => println!("turn failed: {e}"),
        }
        explorer.wait(300, 4000);
        explorer.picture("turned");
    }
    is_over(500)
}
