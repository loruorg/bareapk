//! Runs the tests of Android's own suite (CTS) for the core library, and says which ones fail and why.
//!
//! The APKs of the modules come from the suite that Google publishes. They stay in a folder outside of the repository. Each
//! test class runs in a process of its own with a time limit. A test that Android's own list of known failures has does not
//! count.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::java_fixtures::{Result, Tools, execute, make_dex};

/// Longer than any class needs that ends.
const LIMIT: Duration = Duration::from_secs(120);
/// Lines of the summary for each module.
const MOST: usize = 40;

/// What a class did.
#[derive(Default)]
struct Outcome {
    run: usize,
    ignored: usize,
    /// Name of the test, reason, and place.
    failures: Vec<[String; 3]>,
    /// Why the class did not come to its end.
    broken: Option<String>,
}

/// `cts FOLDER [JOBS] [TEXT]`
pub fn run(arguments: &[String]) -> std::result::Result<(), String> {
    let Some(folder) = arguments.first() else {
        return Err("name a folder with APKs of the suite: cargo xtask cts FOLDER [JOBS] [TEXT]".into());
    };
    let jobs = arguments.get(1).map_or(Ok(4), |s| s.parse()).map_err(|e| format!("JOBS: {e}"))?;
    let only = arguments.get(2).map_or("", String::as_str);
    test(Path::new(folder), jobs, only).map_err(|e| e.to_string())
}

fn test(folder: &Path, jobs: usize, only: &str) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let image =
        std::env::var_os("BAREAPK_IMAGE").ok_or("BAREAPK_IMAGE is not set. It names a platform folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join("cts");
    let classes = out.join("classes");
    std::fs::create_dir_all(&classes)?;
    let tools = Tools::find()?;
    execute(
        Command::new(tools.java.join("javac"))
            .args(["-nowarn", "-g", "--release", "17", "-encoding", "UTF-8", "-d"])
            .arg(&classes)
            .arg(root.join("tests/cts/CoreTests.java")),
    )?;
    make_dex(&tools, &classes, &out)?;
    let build = ["build", "--profile", "quick", "-p", "bareapk-vm", "--example", "run"];
    if !Command::new(env!("CARGO")).current_dir(root).args(build).status()?.success() {
        return Err("the runtime does not build".into());
    }
    let program = target.join("quick/examples").join(format!("run{}", std::env::consts::EXE_SUFFIX));
    let mut modules: Vec<PathBuf> = std::fs::read_dir(folder)?.filter_map(|e| Some(e.ok()?.path())).collect();
    modules.sort();
    modules.retain(|p| p.extension().is_some_and(|e| e == "apk"));
    let helper = folder.join("CtsLibcoreTestRunner.apk");
    for module in modules.iter().filter(|m| **m != helper) {
        let name = module.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        // Some modules get their JUnit from the other APK.
        let path = [&out.join("programs.dex"), module, &helper].map(|p| p.to_string_lossy().into_owned());
        let start = |arguments: &[&str]| {
            let mut command = Command::new(&program);
            // Some tests connect to public servers, and a suite that runs often must not.
            command
                .arg("--offline")
                .arg("--image")
                .arg(&image)
                .args(["-Djava.io.tmpdir=/tmp", "-Duser.home=/tmp"]);
            command.arg(path.join(if cfg!(windows) { ";" } else { ":" })).arg("CoreTests").args(arguments);
            command
        };
        // The program puts the folder of each file of the path there.
        let inside = format!("/data/app/1/{name}.apk");
        let (list, broken) = finish(start(&["list", &inside]))?;
        if let Some(why) = broken {
            return Err(format!("{name}: no list of its classes: {why}").into());
        }
        let all: Vec<&str> = list.lines().filter(|l| !l.contains(' ') && l.contains(only)).collect();
        let known = known_failures(module)?;
        let next = AtomicUsize::new(0);
        let done: Mutex<BTreeMap<&str, Outcome>> = Mutex::default();
        std::thread::scope(|s| {
            for _ in 0..jobs {
                s.spawn(|| {
                    while let Some(class) = all.get(next.fetch_add(1, Relaxed)) {
                        let outcome = match finish(start(&["run", class])) {
                            Ok((text, end)) => read(&text, end, &known),
                            Err(e) => Outcome { broken: Some(e.to_string()), ..Outcome::default() },
                        };
                        done.lock().unwrap_or_else(|e| e.into_inner()).insert(class, outcome);
                    }
                });
            }
        });
        let done = done.into_inner().unwrap_or_else(|e| e.into_inner());
        report(&name, &done, &out.join(&name).with_extension("tsv"))?;
    }
    Ok(())
}

/// Runs a program until its end or the time limit, and gives what it printed and why it did not end well.
fn finish(mut command: Command) -> Result<(String, Option<String>)> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let read = |from: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            // What came until the pipe broke is enough.
            let _ = from.map(|mut f| f.read_to_end(&mut bytes));
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as _));
    let errors = read(child.stderr.take().map(|p| Box::new(p) as _));
    let end = Instant::now() + LIMIT;
    let mut why = None;
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => break,
            Some(status) => {
                why = Some(status.to_string());
                break;
            }
            None if Instant::now() > end => {
                why = Some("time limit".to_owned());
                child.kill()?;
                child.wait()?;
                break;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let (out, errors) = (out.join().unwrap_or_default(), errors.join().unwrap_or_default());
    if let Some(why) = &mut why {
        // The last line often has the reason.
        let last = errors.lines().rev().find(|l| !l.trim_start().starts_with("at ") && !l.is_empty());
        last.into_iter().for_each(|l| *why += &format!(": {l}"));
    }
    Ok((out, why))
}

/// The names in Android's lists of tests that fail on its own devices: `package.Class#method`, a class or a package.
fn known_failures(apk: &Path) -> Result<Vec<String>> {
    let apk = bareapk_apk::zip::Archive::open(apk).map_err(|e| e.to_string())?;
    let mut names = Vec::new();
    for list in ["knownfailures.txt", "virtualdeviceknownfailures.txt"] {
        // Small modules have none.
        let Ok(text) = apk.read_name(list) else { continue };
        let text = String::from_utf8_lossy(&text).into_owned();
        let quoted = text.split('"').skip(1).step_by(2);
        names.extend(quoted.filter(|t| t.contains('.') && !t.contains(' ')).map(String::from));
    }
    Ok(names)
}

fn read(text: &str, end: Option<String>, known: &[String]) -> Outcome {
    let mut out = Outcome::default();
    for line in text.lines() {
        let words: Vec<&str> = line.split('\t').collect();
        match words[..] {
            ["FAIL", test, why, place] => {
                let name = test.trim_end_matches(')').split_once('(').map(|(m, c)| format!("{c}#{m}"));
                let name = name.unwrap_or_else(|| test.to_owned());
                if known.iter().any(|k| name.strip_prefix(k.as_str()).is_some_and(is_whole)) {
                    out.ignored += 1;
                } else {
                    out.failures.push([name, why.to_owned(), place.to_owned()]);
                }
            }
            ["CLASS", _, run, ignored, _] => {
                out.run = run.parse().unwrap_or(0);
                out.ignored += ignored.parse::<usize>().unwrap_or(0);
                return out;
            }
            _ => {}
        }
    }
    out.broken = Some(end.unwrap_or_else(|| "the class did not come to its end".into()));
    out
}

/// True if a name ends where a part of it ends.
fn is_whole(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(['#', '.', '$', '['])
}

/// A reason without what differs between tests, so that equal ones come together.
fn shape(why: &str) -> String {
    let mut out = String::new();
    for c in why.chars().take(120) {
        let c = if c.is_ascii_digit() { '0' } else { c };
        if c != '0' || !out.ends_with('0') {
            out.push(c);
        }
    }
    out
}

fn report(name: &str, done: &BTreeMap<&str, Outcome>, to: &Path) -> Result<()> {
    let sum = |f: fn(&Outcome) -> usize| done.values().map(f).sum::<usize>();
    let (run, failed) = (sum(|o| o.run), sum(|o| o.failures.len()));
    let broken: Vec<_> = done.iter().filter_map(|(c, o)| Some((*c, o.broken.as_ref()?))).collect();
    println!(
        "{name}: {} classes, {run} tests, {failed} failed, {} known or ignored, {} classes did not end",
        done.len(),
        sum(|o| o.ignored),
        broken.len()
    );
    let mut table = String::new();
    let mut kinds: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (class, outcome) in done {
        for [test, why, place] in &outcome.failures {
            table += &format!("{test}\t{why}\t{place}\n");
            kinds.entry(shape(why)).or_default().push(test);
        }
        if let Some(why) = &outcome.broken {
            table += &format!("{class}\t{why}\t\n");
            kinds.entry(shape(why)).or_default().push(class);
        }
    }
    std::fs::write(to, table)?;
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|k| std::cmp::Reverse(k.1.len()));
    for (why, tests) in kinds.iter().take(MOST) {
        println!("  {:4} {why}: {}", tests.len(), tests[0]);
    }
    println!("  all: {}", to.display());
    Ok(())
}
