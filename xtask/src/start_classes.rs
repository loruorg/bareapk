//! Writes `crates/bareapk-framework/src/start/classes.txt`: the classes of the platform that a start image has.
//!
//! Each APK of a folder runs for some seconds without a start image, and tells which classes it used. The list has the
//! classes that several apps need, in the order of their first use. The lists of each app stay in `target/start-classes`.
//! When the folder is that one, no app runs again.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// Seconds that each app runs.
const SECONDS: &str = "4";
/// A class is in the list if at least this part of the apps use it.
const LEAST: f64 = 0.05;

/// What is known about a class from all apps.
#[derive(Default)]
struct Use {
    apps: usize,
    started: usize,
    /// The sum of its places in the lists of the apps, as parts of their lengths.
    place: f64,
}

/// `start-classes FOLDER [JOBS]`
pub fn run(arguments: &[String]) -> std::result::Result<(), String> {
    let Some(folder) = arguments.first() else {
        return Err("name a folder with APKs or with lists: cargo xtask start-classes FOLDER [JOBS]".into());
    };
    let jobs = arguments.get(1).map_or(Ok(4), |s| s.parse()).map_err(|e| format!("JOBS: {e}"))?;
    write(Path::new(folder), jobs).map_err(|e| e.to_string())
}

fn write(folder: &Path, jobs: usize) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)?.filter_map(|e| Some(e.ok()?.path())).collect();
    files.sort();
    let is = |p: &PathBuf, kinds: &[&str]| p.extension().is_some_and(|e| kinds.iter().any(|k| e == *k));
    let lists = files.iter().filter(|p| is(p, &["txt"]));
    let mut lists = lists.map(|p| Ok(std::fs::read_to_string(p)?)).collect::<Result<Vec<_>>>()?;
    files.retain(|p| is(p, &["apk", "apks", "xapk", "apkm"]));
    if !files.is_empty() {
        lists.extend(record(root, &files, jobs)?);
    }
    lists.retain(|l| !l.is_empty());
    if lists.is_empty() {
        return Err("no app ran".into());
    }
    let path = root.join("crates/bareapk-framework/src/start/classes.txt");
    let text = choose(&lists);
    std::fs::write(&path, &text)?;
    let classes = text.lines().filter(|l| !l.starts_with('#')).count();
    println!("{}: {classes} classes from {} apps", path.display(), lists.len());
    Ok(())
}

/// Runs each app and gives the lists of their classes.
fn record(root: &Path, apks: &[PathBuf], jobs: usize) -> Result<Vec<String>> {
    let image =
        std::env::var_os("BAREAPK_IMAGE").ok_or("BAREAPK_IMAGE is not set. It names a platform folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join("start-classes");
    std::fs::create_dir_all(&out)?;
    let build = ["build", "--profile", "quick", "-p", "bareapk-framework", "--example", "app"];
    if !Command::new(env!("CARGO")).current_dir(root).args(build).status()?.success() {
        return Err("the runtime does not build".into());
    }
    let program = target.join("quick/examples").join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let (next, lists) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| {
                while let Some(apk) = apks.get(next.fetch_add(1, Relaxed)) {
                    let name = apk.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let file = out.join(format!("{name}.txt"));
                    // A list of an earlier run would hide that the app does not start any more.
                    let _ = std::fs::remove_file(&file);
                    let mut command = Command::new(&program);
                    command.envs([("TMPDIR", &out), ("TMP", &out), ("TEMP", &out)]);
                    command.args(["--offline", "--seconds", SECONDS, "--image"]).arg(&image);
                    let done = command.arg("--classes").arg(&file).arg(apk).output();
                    match done.and_then(|_| std::fs::read_to_string(&file)) {
                        Ok(list) => {
                            println!("{name}: {} classes", list.lines().count());
                            lists.lock().unwrap_or_else(|e| e.into_inner()).push(list);
                        }
                        Err(e) => println!("{name}: {e}"),
                    }
                }
            });
        }
    });
    Ok(lists.into_inner().unwrap_or_else(|e| e.into_inner()))
}

fn choose(lists: &[String]) -> String {
    let mut all: BTreeMap<&str, Use> = BTreeMap::new();
    for list in lists {
        let names: Vec<&str> = list.lines().filter(|l| !l.starts_with('#')).collect();
        for (n, line) in names.iter().enumerate() {
            let name = line.strip_prefix('-').unwrap_or(line);
            let u = all.entry(name).or_default();
            u.apps += 1;
            u.started += usize::from(!line.starts_with('-'));
            u.place += n as f64 / names.len() as f64;
        }
    }
    let least = (lists.len() as f64 * LEAST).max(1.0);
    let mut chosen: Vec<(&str, &Use)> =
        all.iter().filter(|(_, u)| u.apps as f64 >= least).map(|(n, u)| (*n, u)).collect();
    let place = |u: &Use| u.place / u.apps as f64;
    chosen.sort_by(|a, b| place(a.1).total_cmp(&place(b.1)).then(a.0.cmp(b.0)));
    let mut out = format!(
        "# Classes of the platform that apps use at their start, from {} apps, in the order of their first use. Those with a\n\
         # minus are linked and not started. Made by `cargo xtask start-classes`, do not change it by hand.\n",
        lists.len()
    );
    for (name, u) in chosen {
        // An initializer that runs too early costs nothing in a session.
        out += if u.started == 0 { "-" } else { "" };
        out += name;
        out += "\n";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_come_in_the_order_of_their_use() {
        let lists = ["a/A\n-b/B\nc/C\nd/D\n", "a/A\nb/B\nd/D\n-e/E\n", "-e/E\na/A\n"].map(String::from);
        let text = choose(&lists);
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(lines, ["a/A", "b/B", "-e/E", "c/C", "d/D"]);
    }

    #[test]
    fn a_class_of_one_app_among_many_is_left_out() {
        let mut lists = vec!["a/A\n".to_owned(); 40];
        lists[7] = "x/Only\na/A\n".into();
        assert!(!choose(&lists).contains("x/Only"));
        assert!(choose(&lists[..8]).contains("x/Only"));
    }
}
