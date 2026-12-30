//! Runs every APK of a folder for some seconds and says how far each one gets.
//!
//! The logs and the last pictures go to `target/survey`.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// Apps that run at the same time.
const AT_ONCE: usize = 6;

/// What one app did.
struct Outcome {
    name: String,
    /// Milliseconds until the first picture.
    first_frame: Option<u64>,
    /// Why it ended, or nothing if it still ran.
    end: Option<String>,
    missing: Vec<String>,
}

/// `survey FOLDER [SECONDS]`
pub fn run(arguments: &[String]) -> std::result::Result<(), String> {
    let Some(folder) = arguments.first() else {
        return Err("name a folder with APKs: cargo xtask survey FOLDER [SECONDS]".into());
    };
    let seconds = arguments.get(1).map_or(Ok(8), |s| s.parse()).map_err(|e| format!("SECONDS: {e}"))?;
    survey(Path::new(folder), seconds).map_err(|e| e.to_string())
}

fn survey(folder: &Path, seconds: u32) -> Result<()> {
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
    let build = ["build", "--release", "-p", "bareapk-framework", "--example", "app"];
    if !Command::new(env!("CARGO")).current_dir(root).args(build).status()?.success() {
        return Err("the runtime does not build".into());
    }
    let program = target.join("release/examples").join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let mut apks: Vec<PathBuf> = std::fs::read_dir(folder)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| ["apk", "apks", "xapk", "apkm"].iter().any(|k| e == *k)))
        .collect();
    apks.sort();
    let next = AtomicUsize::new(0);
    let outcomes: Mutex<Vec<Outcome>> = Mutex::default();
    let failed: Mutex<Option<String>> = Mutex::default();
    std::thread::scope(|s| {
        for _ in 0..AT_ONCE {
            s.spawn(|| {
                while let Some(apk) = apks.get(next.fetch_add(1, Relaxed)) {
                    let name = apk.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let done = Command::new(&program)
                        // The program keeps its profiles in the folder for temporary files.
                        .envs([("TMPDIR", &profiles), ("TMP", &profiles), ("TEMP", &profiles)])
                        .args(["--missing", "--seconds", &seconds.to_string(), "--image"])
                        .arg(&image)
                        .arg("--picture")
                        .arg(out.join(format!("{name}.png")))
                        .arg(apk)
                        .output();
                    match done {
                        Ok(done) => {
                            let log = [done.stdout, done.stderr].concat();
                            // The summary does not need the file.
                            let _ = std::fs::write(out.join(format!("{name}.txt")), &log);
                            let text = String::from_utf8_lossy(&log);
                            let outcome = read_log(name, &text, done.status.success());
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
    print(&outcomes);
    println!("\nlogs and pictures: {}", out.display());
    Ok(())
}

fn read_log(name: String, text: &str, success: bool) -> Outcome {
    let after = |mark: &str| text.split_once(mark).map(|(_, rest)| rest);
    let digits = |rest: &str| rest.split(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse().ok());
    let first_frame = after("FirstFrame { after_ms: ").and_then(digits);
    let line = |rest: &str| rest.lines().next().unwrap_or_default().to_owned();
    let end = after(" ended: ").map(line).map(|end| {
        // The last cause of an exception says the most.
        let cause = end.rsplit_once("Caused by: ").map_or(end.as_str(), |(_, cause)| cause);
        cause.replace("\\n\\t", " ").chars().take(150).collect()
    });
    let end =
        end.or_else(|| after("error: ").map(line)).or_else(|| (!success).then(|| "the process died".into()));
    let missing = text.lines().filter_map(|l| l.strip_prefix("missing: "));
    let missing = missing.filter_map(|l| Some(l.split('(').next()?.trim().to_owned())).collect();
    Outcome { name, first_frame, end, missing }
}

fn print(outcomes: &[Outcome]) {
    for o in outcomes {
        let frame = o.first_frame.map_or("no picture".into(), |ms| format!("{ms} ms"));
        println!("{:50.50} {frame:>10}  {}", o.name, o.end.as_deref().unwrap_or("runs"));
    }
    let mut missing: Vec<(usize, &str)> = Vec::new();
    for name in outcomes.iter().flat_map(|o| &o.missing) {
        match missing.iter_mut().find(|(_, known)| known == name) {
            Some((count, _)) => *count += 1,
            None => missing.push((1, name)),
        }
    }
    missing.sort_by(|a, b| b.cmp(a));
    println!("\nmissing in most apps:");
    missing.iter().take(20).for_each(|(count, name)| println!("{count:4} {name}"));
    let pictures = outcomes.iter().filter(|o| o.first_frame.is_some()).count();
    let alive = outcomes.iter().filter(|o| o.first_frame.is_some() && o.end.is_none()).count();
    println!("\n{} apps, {pictures} with a picture, {alive} still run at the end", outcomes.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_logs() {
        let text = "  12 FirstFrame { after_ms: 140 }\n 90 ended: Crashed { trace: \"A\\n\\tat b\\nCaused by: B: c\\n\\tat d\" }\n\
                    missing: a.B.c()V (2)\n";
        let o = read_log("app".into(), text, true);
        assert_eq!((o.first_frame, o.end.as_deref()), (Some(140), Some("B: c at d\" }")));
        assert_eq!(o.missing, ["a.B.c"]);
        let o = read_log("app".into(), "error: no", true);
        assert_eq!((o.first_frame, o.end.as_deref()), (None, Some("no")));
    }
}
