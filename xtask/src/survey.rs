//! Uses every APK of a folder as a person would and says how far each one gets.
//!
//! Each app is started, tapped through, turned and started again with what it saved. The logs and the pictures go to
//! `target/survey`.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// How many steps a visit has.
const STEPS: usize = 12;
/// Seconds that an app runs on after the steps, and in the second run.
const REST: usize = 4;

/// What one app did.
#[derive(Debug, Default, PartialEq)]
struct Outcome {
    name: String,
    /// Milliseconds until the first picture.
    first_frame: Option<u64>,
    /// Steps that were taken in the first run.
    steps: usize,
    /// Why the first run ended, or nothing if the app still ran.
    end: Option<String>,
    /// The same for the second run.
    second_end: Option<String>,
    missing: Vec<String>,
}

impl Outcome {
    fn is_usable(&self) -> bool {
        self.first_frame.is_some() && self.end.is_none() && self.second_end.is_none()
    }
}

/// `survey FOLDER [JOBS] [NAME...]`
pub fn run(arguments: &[String]) -> std::result::Result<(), String> {
    let Some(folder) = arguments.first() else {
        return Err("name a folder with APKs: cargo xtask survey FOLDER [JOBS] [NAME...]".into());
    };
    let jobs = arguments.get(1).map_or(Ok(6), |s| s.parse()).map_err(|e| format!("JOBS: {e}"))?;
    let names = arguments.get(2..).unwrap_or_default();
    survey(Path::new(folder), jobs, names).map_err(|e| e.to_string())
}

fn survey(folder: &Path, jobs: usize, names: &[String]) -> Result<()> {
    let image =
        std::env::var_os("BAREAPK_IMAGE").ok_or("BAREAPK_IMAGE is not set. It names a platform folder")?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join("survey");
    let profiles = out.join("profiles");
    if profiles.exists() {
        std::fs::remove_dir_all(&profiles)?;
    }
    std::fs::create_dir_all(&profiles)?;
    let build = ["build", "--profile", "quick", "-p", "bareapk-framework", "--example", "app"];
    if !Command::new(env!("CARGO")).current_dir(root).args(build).status()?.success() {
        return Err("the runtime does not build".into());
    }
    let program = target.join("quick/examples").join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let mut apks: Vec<PathBuf> = std::fs::read_dir(folder)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| ["apk", "apks", "xapk", "apkm"].iter().any(|k| e == *k)))
        .filter(|p| names.is_empty() || names.iter().any(|n| p.to_string_lossy().contains(n.as_str())))
        .collect();
    apks.sort();
    let next = AtomicUsize::new(0);
    let outcomes: Mutex<Vec<Outcome>> = Mutex::default();
    let failed: Mutex<Option<String>> = Mutex::default();
    let visit = |apk: &Path, name: &str, second: bool| -> std::io::Result<String> {
        let kind = if second { "-2" } else { "" };
        let steps = if second { 3 } else { STEPS };
        let mut command = Command::new(&program);
        command
            // The program keeps its profiles in the folder for temporary files.
            .envs([("TMPDIR", &profiles), ("TMP", &profiles), ("TEMP", &profiles)])
            .args([
                "--offline",
                "--missing",
                "--seconds",
                &REST.to_string(),
                "--use",
                &steps.to_string(),
                "--image",
            ])
            .arg(&image)
            .arg("--picture")
            .arg(out.join(format!("{name}{kind}.png")))
            .arg(apk);
        if second {
            command.arg("--keep");
        }
        let done = command.output()?;
        let mut log = [done.stdout, done.stderr].concat();
        if !done.status.success() {
            log.extend_from_slice(format!("\nerror: the process died: {}\n", done.status).as_bytes());
        }
        // The summary does not need the file.
        let _ = std::fs::write(out.join(format!("{name}{kind}.txt")), &log);
        Ok(String::from_utf8_lossy(&log).into_owned())
    };
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| {
                while let Some(apk) = apks.get(next.fetch_add(1, Relaxed)) {
                    let name = apk.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let runs = visit(apk, &name, false).and_then(|a| Ok((a, visit(apk, &name, true)?)));
                    match runs {
                        Ok((first, second)) => {
                            let outcome = read_logs(name, &first, &second);
                            println!("{}", line(&outcome));
                            outcomes.lock().unwrap_or_else(|e| e.into_inner()).push(outcome);
                        }
                        Err(e) => *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string()),
                    }
                }
            });
        }
    });
    if let Some(text) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(format!("cannot run {}: {text}", program.display()).into());
    }
    let mut outcomes = outcomes.into_inner().unwrap_or_else(|e| e.into_inner());
    outcomes.sort_by(|a, b| a.name.cmp(&b.name));
    let text = summary(&outcomes);
    std::fs::write(out.join("summary.txt"), &text)?;
    println!("\n{text}\nlogs and pictures: {}", out.display());
    Ok(())
}

/// Why a run ended, if it did not end by itself.
fn end_of(text: &str) -> Option<String> {
    let line = |rest: &str| rest.lines().next().unwrap_or_default().to_owned();
    let after = |mark: &str| text.split_once(mark).map(|(_, rest)| line(rest));
    let end = after(" ended: ").or_else(|| after("error: "))?;
    // An app may close itself, for example with the back key.
    if end.starts_with("Finished { code: 0 ") {
        return None;
    }
    // The last cause of an exception says the most.
    let cause = end.rsplit_once("Caused by: ").map_or(end.as_str(), |(_, cause)| cause);
    Some(cause.replace("\\n\\t", " ").chars().take(220).collect())
}

fn read_logs(name: String, first: &str, second: &str) -> Outcome {
    let digits = |rest: &str| rest.split(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse().ok());
    let first_frame = first.split_once("FirstFrame { after_ms: ").and_then(|(_, rest)| digits(rest));
    let missing = first.lines().chain(second.lines()).filter_map(|l| l.strip_prefix("missing: "));
    let mut missing: Vec<String> =
        missing.filter_map(|l| Some(l.rsplit_once(" (")?.0.trim().to_owned())).collect();
    missing.sort();
    missing.dedup();
    let steps = first.lines().filter(|l| l.starts_with("step ") && !l.contains(" failed: ")).count();
    Outcome { name, first_frame, steps, end: end_of(first), second_end: end_of(second), missing }
}

fn line(o: &Outcome) -> String {
    let frame = o.first_frame.map_or("no picture".into(), |ms| format!("{ms} ms"));
    let end = match (&o.end, &o.second_end) {
        (Some(end), _) => end.clone(),
        (None, Some(end)) => format!("second run: {end}"),
        (None, None) => "usable".into(),
    };
    format!("{:45.45} {frame:>10} {:>2} steps  {end}", o.name, o.steps)
}

/// The names that most apps have, with their counts.
fn most<'a>(names: impl Iterator<Item = &'a str>, count: usize) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    names.for_each(|n| *counts.entry(n).or_default() += 1);
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    counts.iter().take(count).map(|(name, count)| format!("{count:4} {name}\n")).collect()
}

fn summary(outcomes: &[Outcome]) -> String {
    let mut out: String = outcomes.iter().map(|o| line(o) + "\n").collect();
    out += "\nmissing in most apps:\n";
    out += &most(outcomes.iter().flat_map(|o| &o.missing).map(String::as_str), 60);
    out += "\ncauses of most ends:\n";
    let head = |end: &str| end.split([':', '(', ' ']).next().unwrap_or_default().to_owned();
    let ends: Vec<String> =
        outcomes.iter().filter_map(|o| o.end.as_deref().or(o.second_end.as_deref())).map(head).collect();
    out += &most(ends.iter().map(String::as_str), 20);
    let pictures = outcomes.iter().filter(|o| o.first_frame.is_some()).count();
    let usable = outcomes.iter().filter(|o| o.is_usable()).count();
    out + &format!("\n{} apps, {pictures} with a picture, {usable} usable\n", outcomes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_logs() {
        let first = "  12 FirstFrame { after_ms: 140 }\nstep 0: tap a\nstep 1 failed: b\n\
                     90 ended: Crashed { trace: \"A\\n\\tat b\\nCaused by: B: c\\n\\tat d\" }\nmissing: a.B.c()V (2)\n";
        let o = read_logs("app".into(), first, "");
        assert_eq!((o.first_frame, o.steps, o.end.as_deref()), (Some(140), 1, Some("B: c at d\" }")));
        assert_eq!((o.missing.as_slice(), o.is_usable()), (&["a.B.c()V".to_owned()][..], false));
        let o = read_logs("app".into(), "FirstFrame { after_ms: 1 }", "error: no");
        assert_eq!((o.end.clone(), o.second_end.as_deref(), o.is_usable()), (None, Some("no"), false));
        let o = read_logs("app".into(), "FirstFrame { after_ms: 1 }\n 5 ended: Finished { code: 0 }", "");
        assert!(o.is_usable() && summary(&[o]).ends_with("1 apps, 1 with a picture, 1 usable\n"));
    }
}
