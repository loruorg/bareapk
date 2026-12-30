//! Runs an app without a window and prints its log:
//! `app [--image DIR] [--seconds N] [--missing] [--picture FILE.png] app.apk`.

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use bareapk_control::{Engine, EngineHost, Event, ExitReason, FrameView, Request, SessionOptions};
use bareapk_framework::Runtime;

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
        println!("{:>6} frame {}x{}", self.start.elapsed().as_millis(), frame.width, frame.height);
    }
}

fn main() -> ExitCode {
    let mut image = std::env::var("BAREAPK_IMAGE").unwrap_or_default();
    let (mut seconds, mut missing, mut picture, mut apks) = (10, false, None, Vec::new());
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--image" => image = args.next().unwrap_or_default(),
            "--seconds" => seconds = args.next().and_then(|v| v.parse().ok()).unwrap_or(seconds),
            "--missing" => missing = true,
            "--picture" => picture = args.next(),
            _ => apks.push(std::path::PathBuf::from(arg)),
        }
    }
    let Some(first) = apks.first().cloned().filter(|_| !image.is_empty()) else {
        eprintln!("usage: app --image DIR [--seconds N] [--missing] app.apk...");
        return ExitCode::FAILURE;
    };
    let name = first.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let profile = std::env::temp_dir().join(format!("bareapk-profile-{name}"));
    let options = SessionOptions { apks, ..SessionOptions::new(image, first, profile) };
    let (tell, ended) = channel();
    let host = Arc::new(Terminal { start: Instant::now(), ended: Mutex::new(tell) });
    let engine = match Runtime::start(options, host) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let _ = ended.recv_timeout(Duration::from_secs(seconds));
    if let Some(file) = picture {
        let saved =
            engine.handle(Request::Screenshot { raw: false }).map(|(_, png)| std::fs::write(&file, png));
        println!("picture {file}: {saved:?}");
    }
    if missing {
        for (name, count) in engine.missing() {
            println!("missing: {name} ({count})");
        }
    }
    // Threads of the app end with the process.
    std::process::exit(0)
}
