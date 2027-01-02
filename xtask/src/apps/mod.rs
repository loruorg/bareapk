//! Runs the scripts of `tests/apps` with the real program: `apps FOLDER [NAME...]`.
//!
//! The folder has the APKs that the scripts name. Logs and pictures go to `target/apps`.

mod authority;
mod driver;
mod fragments;
mod ftp;
mod long;
mod mail;
mod make;
mod player;
mod report;
mod screen;
mod script;
mod server;
mod stops;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::authority::Authority;
pub use self::driver::Driver;
use self::player::{Places, Player};
use self::report::{Limits, Row, Use};
use self::script::{Content, Scheme, Script};
use self::server::{HOST, Server};

/// When the memory and the processor time of a still app are read, in milliseconds after its start.
const REST_MS: u64 = 6000;

struct Options {
    folder: PathBuf,
    /// Where the scripts are, in place of `tests/apps`.
    scripts: Option<PathBuf>,
    names: Vec<String>,
    image: PathBuf,
    program: Option<PathBuf>,
    /// Program that runs the apps, in place of `program` itself.
    session_program: Option<PathBuf>,
    jobs: usize,
    limits: Limits,
    /// Fail when an app is over a limit.
    strict: bool,
    /// Run the scripts and measure nothing.
    only_scripts: bool,
    /// Options for each start of an app.
    start: Value,
    /// Go on after a line that failed.
    go_on: bool,
    /// Keep each app busy for so long, in place of its script.
    long: Option<Duration>,
    /// An APK with a tool that controls the device.
    tool: Option<PathBuf>,
}

const USAGE: &str =
    "usage: cargo xtask apps FOLDER [NAME...] [--program FILE] [--jobs N] [--strict] [--only-scripts] [--go-on]
         [--start JSON] [--device FILE] [--scripts FOLDER] [--long SECONDS] [--session-program FILE]
         [--tool APK]
         [--first-ms N] [--private-mb N] [--resident-mb N] [--cpu-ms N]
A name is a part of a package name. BAREAPK_IMAGE names the platform folder.
Without --program, the program is built with the profile `quick`.
With --long, no script runs: each app is touched so that it never rests, and has to live so long. With --strict too, an
app that stood still for more than half of the time has failed.
With --tool, each app runs as in a test with Appium: the tool of `tests/fixtures/apps/tests` comes, stops the app and opens it
again, and then the script goes on.";

impl Options {
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let image = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from);
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        let mut out = Self {
            folder: PathBuf::new(),
            scripts: None,
            names: Vec::new(),
            image: image.ok_or("BAREAPK_IMAGE is not set. It names a platform folder")?,
            program: None,
            session_program: None,
            jobs: (cores / 3).clamp(1, 8),
            limits: Limits::default(),
            strict: false,
            only_scripts: false,
            start: Value::Null,
            go_on: false,
            long: None,
            tool: None,
        };
        let (mut plain, mut device) = (Vec::new(), None);
        let mut all = arguments.iter();
        while let Some(argument) = all.next() {
            let mut value = || all.next().ok_or(format!("{argument} needs a value\n{USAGE}"));
            let number = |text: &String| text.parse::<u64>().map_err(|e| format!("{argument} {text}: {e}"));
            match argument.as_str() {
                "--program" => out.program = Some(value()?.into()),
                "--session-program" => {
                    out.session_program = Some(std::path::absolute(value()?).map_err(|e| e.to_string())?);
                }
                "--scripts" => out.scripts = Some(value()?.into()),
                "--jobs" => out.jobs = number(value()?)?.max(1) as usize,
                "--first-ms" => out.limits.first_ms = number(value()?)?,
                "--private-mb" => out.limits.private_mb = number(value()?)?,
                "--resident-mb" => out.limits.resident_mb = number(value()?)?,
                "--cpu-ms" => out.limits.cpu_ms = number(value()?)?,
                "--strict" => out.strict = true,
                "--only-scripts" => out.only_scripts = true,
                "--start" => {
                    let text = value()?;
                    out.start = serde_json::from_str(text).map_err(|e| format!("{argument} {text}: {e}"))?;
                }
                "--device" => {
                    let file = value()?;
                    let text = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
                    let phone: Value = serde_json::from_slice(&text).map_err(|e| format!("{file}: {e}"))?;
                    device = Some(phone);
                }
                "--go-on" => out.go_on = true,
                "--tool" => out.tool = Some(std::path::absolute(value()?).map_err(|e| e.to_string())?),
                "--long" => out.long = Some(Duration::from_secs(number(value()?)?)),
                other if other.starts_with('-') => return Err(format!("no option `{other}`\n{USAGE}")),
                _ => plain.push(argument.clone()),
            }
        }
        if plain.is_empty() {
            return Err(USAGE.into());
        }
        if let Some(device) = device {
            if out.start.is_null() {
                out.start = json!({});
            }
            let start = out.start.as_object_mut().ok_or("--start must be a JSON object")?;
            start.insert("device".into(), device);
        }
        out.folder = std::path::absolute(plain.remove(0)).map_err(|e| e.to_string())?;
        out.names = plain;
        Ok(out)
    }
}

/// Puts the address of the server for pages without one into a text of a script.
fn fill(text: &str) -> String {
    text.replace("{server}", &format!("http://{HOST}")).replace("{host}", HOST)
}

pub fn run(arguments: &[String]) -> Result<(), String> {
    let options = Options::parse(arguments)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let from = options.scripts.clone().unwrap_or_else(|| root.join("tests/apps"));
    let scripts = read_scripts(&from, &options.names)?;
    let program = match &options.program {
        Some(program) => std::path::absolute(program).map_err(|e| e.to_string())?,
        None => build(root, &target)?,
    };
    if !program.is_file() {
        return Err(format!("there is no program {}", program.display()));
    }
    let out = target.join("apps");
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    if let Some(time) = options.long {
        return run_long(&options, &program, &out, &scripts, time);
    }
    stops::watch();
    // Scripts with servers need it.
    let authority = Authority::new()?;
    let platform = out.join("platform");
    if scripts.iter().any(|(_, s)| needs_authority(s)) {
        authority.platform(&options.image, &platform)?;
    }
    let work = Work { options: &options, program: &program, out: &out, authority, platform };
    let mut rows = in_parallel(options.jobs, &scripts, |(name, script)| {
        let row = work.app(name, script);
        println!("{} {name}", if row.failure.is_some() { "FAILED" } else { "passed" });
        row
    });
    // Alone, so that the other apps do not make the first picture late.
    if !options.only_scripts {
        for (row, (name, script)) in rows.iter_mut().zip(&scripts) {
            row.first_ms = work.first_picture(name, script);
        }
    }
    let text = report::summary(&rows, &options.limits);
    std::fs::write(out.join("summary.txt"), &text).map_err(|e| format!("summary.txt: {e}"))?;
    println!("\n{text}\nlogs and pictures: {}", out.display());
    let failed = rows.iter().filter(|r| r.failure.is_some()).count();
    let over = rows.iter().filter(|r| !r.over(&options.limits).is_empty()).count();
    if failed > 0 || options.strict && over > 0 {
        return Err(format!("{failed} of {} apps failed, {over} are over a limit", rows.len()));
    }
    Ok(())
}

/// Keeps each app busy for so long. Logs go to the same places as those of scripts.
fn run_long(
    options: &Options,
    program: &Path,
    out: &Path,
    scripts: &[(String, Script)],
    time: Duration,
) -> Result<(), String> {
    let one = |(name, script): &(String, Script)| -> Result<String, String> {
        let folder = data_folder(out, name, "long")?;
        let apk = apk_of(&options.folder, script)?;
        let mut driver = Driver::start(program, options.session_program.as_deref(), &options.image, &folder)?;
        let done = long::run(&mut driver, name, &apk, &options.start, &script.allowed, time);
        std::fs::write(out.join(format!("{name}.long.log")), report::log(&driver.events()))
            .map_err(|e| format!("the log: {e}"))?;
        drop(driver);
        let busy = done?;
        let _ = std::fs::remove_dir_all(&folder);
        if options.strict && busy.is_idle() {
            return Err(format!("it did nothing for more than half of the time: {busy}"));
        }
        Ok(busy.to_string())
    };
    let lines = in_parallel(options.jobs, scripts, |item| {
        let (word, text, failed) = match one(item) {
            Ok(text) => ("passed", text, false),
            Err(text) => ("FAILED", text, true),
        };
        let line = format!("{word} {:46} {}", item.0, text.trim_end().replace('\n', "\n    "));
        println!("{line}");
        (line, failed)
    });
    let failed = lines.iter().filter(|(_, failed)| *failed).count();
    let text: String = lines.iter().map(|(line, _)| format!("{line}\n")).collect();
    std::fs::write(out.join("long.txt"), text).map_err(|e| format!("long.txt: {e}"))?;
    println!("\n{} of {} apps passed\nlogs: {}", lines.len() - failed, lines.len(), out.display());
    if failed > 0 { Err(format!("{failed} of {} apps failed", lines.len())) } else { Ok(()) }
}

/// An empty folder for the data of one run.
fn data_folder(out: &Path, name: &str, kind: &str) -> Result<PathBuf, String> {
    let folder = out.join("data").join(format!("{name}-{kind}"));
    if folder.exists() {
        std::fs::remove_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    Ok(folder)
}

/// The file of the app, if it is the one that the script means.
fn apk_of(folder: &Path, script: &Script) -> Result<PathBuf, String> {
    let apk = folder.join(&script.apk);
    let bytes = std::fs::read(&apk).map_err(|e| format!("{}: {e}", apk.display()))?;
    let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if sum != script.sha256 {
        return Err(format!("{} is another file: its SHA-256 is {sum}", apk.display()));
    }
    Ok(apk)
}

/// Only servers with a certificate need a platform folder that trusts them.
fn needs_authority(script: &Script) -> bool {
    script.mailbox.is_some() || script.pages.iter().any(|page| page.scheme == Scheme::Https)
}

fn build(root: &Path, target: &Path) -> Result<PathBuf, String> {
    let arguments = ["build", "--profile", "quick", "-p", "bareapk"];
    let done = Command::new(env!("CARGO")).current_dir(root).args(arguments).status();
    if !done.map_err(|e| format!("cannot run cargo: {e}"))?.success() {
        return Err("the program does not build".into());
    }
    Ok(target.join("quick").join(format!("bareapk{}", std::env::consts::EXE_SUFFIX)))
}

fn read_scripts(folder: &Path, names: &[String]) -> Result<Vec<(String, Script)>, String> {
    let entries = std::fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut out = Vec::new();
    for file in entries.filter_map(|e| Some(e.ok()?.path())) {
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let wanted = names.is_empty() || names.iter().any(|n| name.contains(n.as_str()));
        if !wanted || file.extension().is_none_or(|e| e != "txt") {
            continue;
        }
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        out.push((name, Script::parse(&text).map_err(|e| format!("{}: {e}", file.display()))?));
    }
    if out.is_empty() {
        return Err(format!("no script in {} has such a name", folder.display()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Results in the order of the items.
fn in_parallel<T: Sync, R: Send>(jobs: usize, items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<(usize, R)>> = Mutex::default();
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Relaxed);
                    let Some(item) = items.get(at) else { break };
                    let result = work(item);
                    done.lock().unwrap_or_else(PoisonError::into_inner).push((at, result));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}

struct Work<'a> {
    options: &'a Options,
    program: &'a Path,
    out: &'a Path,
    authority: Authority,
    /// The platform folder for scripts with servers.
    platform: PathBuf,
}

impl Work<'_> {
    fn driver(&self, image: &Path, data: &Path) -> Result<Driver, String> {
        Driver::start(self.program, self.options.session_program.as_deref(), image, data)
    }

    fn app(&self, name: &str, script: &Script) -> Row {
        let mut row = Row { name: name.to_owned(), ..Row::default() };
        // What it uses does not depend on the script, so both run at the same time.
        std::thread::scope(|scope| {
            let measured = !self.options.only_scripts;
            let rest = scope.spawn(move || if measured { self.at_rest(name, script) } else { None });
            let (failure, events) = match self.play(name, script) {
                Ok(found) => found,
                Err(why) => (Some(why), Vec::new()),
            };
            row.missing = report::missing(&events);
            row.failure = failure.or_else(|| report::exception(&events, &script.allowed, &stops::known()));
            row.used = rest.join().unwrap_or_default();
        });
        row
    }

    /// Gives the failure of the script and all events.
    fn play(&self, name: &str, script: &Script) -> Result<(Option<String>, Vec<Value>), String> {
        let folder = data_folder(self.out, name, "script")?;
        let shared = folder.join("shared");
        std::fs::create_dir_all(&shared).map_err(|e| format!("{}: {e}", shared.display()))?;
        let mut pages = script.pages.clone();
        pages.iter_mut().for_each(|page| page.content = Content::Bytes(page.content.filled(fill)));
        // Without servers a script gets no network at all, so it means the same on each computer.
        let start = || Server::start(pages, script.mailbox.clone(), &self.authority);
        let server = script.has_server().then(start).transpose()?;
        for file in &script.files {
            let path = shared.join(&file.name);
            let parent = path.parent().unwrap_or(&shared);
            let content = file.content.filled(fill);
            std::fs::create_dir_all(parent)
                .and_then(|()| std::fs::write(&path, content))
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let places = Places {
            apk: apk_of(&self.options.folder, script)?,
            shared,
            data: folder.clone(),
            out: self.out.to_owned(),
            name: name.to_owned(),
            start: self.options.start.clone(),
            tool: self.options.tool.clone(),
        };
        let image = if needs_authority(script) { &self.platform } else { &self.options.image };
        let mut driver = self.driver(image, &folder)?;
        let mut player = Player::new(&mut driver, &places, server.as_ref());
        let result = player.play(script, self.options.go_on);
        // The app may have ended, and then there is nothing to see.
        let _ = player.picture(if result.is_ok() { "end" } else { "failed" });
        let story = std::mem::take(&mut player.story);
        std::fs::write(self.out.join(format!("{name}.steps.txt")), story)
            .map_err(|e| format!("the steps: {e}"))?;
        let events = driver.events();
        std::fs::write(self.out.join(format!("{name}.log")), report::log(&events))
            .map_err(|e| format!("the log: {e}"))?;
        drop(driver);
        // Only a failure needs the data of the app.
        if result.is_ok() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        Ok((result.err(), events))
    }

    /// Starts the app without a script on a screen of 720 x 1280. It has no network: a measurement runs often, and the
    /// servers of the app belong to others.
    fn start_plain(&self, name: &str, kind: &str, script: &Script) -> Option<(Driver, String, PathBuf)> {
        let folder = data_folder(self.out, name, kind).ok()?;
        let mut driver = self.driver(&self.options.image, &folder).ok()?;
        let options = json!({
            "apk": self.options.folder.join(&script.apk),
            "width": 720, "height": 1280, "density": 320, "locale": "en-US", "offline": true,
        });
        let running = driver.ask("start", &options).ok()?;
        Some((driver, running["id"].as_str()?.to_owned(), folder))
    }

    /// What an app uses that nobody touches.
    fn at_rest(&self, name: &str, script: &Script) -> Option<Use> {
        let (mut driver, app, folder) = self.start_plain(name, "rest", script)?;
        std::thread::sleep(Duration::from_millis(REST_MS));
        let stats = driver.ask("act", &json!({ "app": app, "action": "stats" })).ok();
        drop(driver);
        let _ = std::fs::remove_dir_all(folder);
        let stats = stats?;
        let number = |name: &str| stats[name].as_u64().unwrap_or(0);
        Some(Use {
            private_mb: number("memory_bytes") >> 20,
            resident_mb: number("resident_bytes") >> 20,
            cpu_ms: number("cpu_ms"),
        })
    }

    /// Milliseconds until the first picture of the second start, when the files of the app are in the cache.
    fn first_picture(&self, name: &str, script: &Script) -> Option<u64> {
        let (driver, _, folder) = self.start_plain(name, "first", script)?;
        let event = driver
            .event(0, Duration::from_secs(10), |e| e["event"] == "first_frame" || e["event"] == "ended");
        drop(driver);
        let _ = std::fs::remove_dir_all(folder);
        event?.1["after_ms"].as_u64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_script_can_be_read() {
        for folder in ["../tests/apps", "../tests/package"] {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
            for (name, script) in read_scripts(&folder, &[]).unwrap() {
                assert!(script.apk.starts_with(&name), "{name} runs {}", script.apk);
            }
        }
    }

    #[test]
    fn keeps_the_order_of_parallel_work() {
        let all: Vec<u32> = (0..100).collect();
        assert_eq!(in_parallel(7, &all, |n| n * 2), all.iter().map(|n| n * 2).collect::<Vec<_>>());
    }
}
