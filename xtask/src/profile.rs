//! Writes `crates/bareapk-jit/src/platform.txt`: the methods of the platform that get machine code ahead of time.
//!
//! Each APK of a folder is used for some steps while the interpreter counts what runs. Each app has the same weight. The
//! list has the methods in which nearly all of the time goes, first those that nearly all apps use. The counts of each app
//! stay in `target/profile`. When the folder is that one, no app runs again.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// Steps that a visit has, and seconds that the app runs on.
const STEPS: &str = "6";
const REST: &str = "2";
/// The part of all counts that the list covers.
const COVERED: f64 = 0.97;
/// Groups of the list: methods that at least this part of the apps use.
const GROUPS: [f64; 3] = [0.8, 0.3, 0.0];

/// A class and a method with its types.
type Name = (String, String);

/// What is known about a method from all apps.
#[derive(Default)]
struct Use {
    apps: usize,
    /// The sum of its parts in the counts of the apps.
    weight: f64,
}

/// `profile FOLDER [JOBS]`
pub fn run(arguments: &[String]) -> std::result::Result<(), String> {
    let Some(folder) = arguments.first() else {
        return Err("name a folder with APKs or with counts: cargo xtask profile FOLDER [JOBS]".into());
    };
    let jobs = arguments.get(1).map_or(Ok(4), |s| s.parse()).map_err(|e| format!("JOBS: {e}"))?;
    profile(Path::new(folder), jobs).map_err(|e| e.to_string())
}

fn profile(folder: &Path, jobs: usize) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)?.filter_map(|e| Some(e.ok()?.path())).collect();
    files.sort();
    let is = |p: &PathBuf, kinds: &[&str]| p.extension().is_some_and(|e| kinds.iter().any(|k| e == *k));
    let counts = files.iter().filter(|p| is(p, &["txt"]));
    let mut lists = counts.map(|p| Ok(read(&std::fs::read_to_string(p)?))).collect::<Result<Vec<_>>>()?;
    files.retain(|p| is(p, &["apk", "apks", "xapk", "apkm"]));
    if !files.is_empty() {
        lists.extend(count(root, &files, jobs)?);
    }
    lists.retain(|l| !l.is_empty());
    if lists.is_empty() {
        return Err("no app ran".into());
    }
    let path = root.join("crates/bareapk-jit/src/platform.txt");
    let text = choose(&lists);
    std::fs::write(&path, &text)?;
    let methods = text.lines().filter(|l| l.starts_with(' ')).count();
    println!("{}: {methods} methods from {} apps", path.display(), lists.len());
    Ok(())
}

/// Uses each app and counts what runs.
fn count(root: &Path, apks: &[PathBuf], jobs: usize) -> Result<Vec<Vec<(Name, u32)>>> {
    let image =
        std::env::var_os("BAREAPK_IMAGE").ok_or("BAREAPK_IMAGE is not set. It names a platform folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join("profile");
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
                    command.args(["--seconds", REST, "--use", STEPS, "--image"]).arg(&image);
                    let done = command.arg("--methods").arg(&file).arg(apk).output();
                    match done.and_then(|_| std::fs::read_to_string(&file)) {
                        Ok(list) => {
                            let uses = read(&list);
                            println!("{name}: {} methods", uses.len());
                            lists.lock().unwrap_or_else(|e| e.into_inner()).push(uses);
                        }
                        Err(e) => println!("{name}: {e}"),
                    }
                }
            });
        }
    });
    Ok(lists.into_inner().unwrap_or_else(|e| e.into_inner()))
}

/// The methods of a list with their counts.
fn read(list: &str) -> Vec<(Name, u32)> {
    let mut class = "";
    let mut out = Vec::new();
    for line in list.lines() {
        match line.strip_prefix(' ').and_then(|l| l.split_once(' ')) {
            None => class = line,
            Some((count, method)) => {
                out.extend(count.parse().ok().map(|n| ((class.to_owned(), method.to_owned()), n)));
            }
        }
    }
    out
}

fn choose(lists: &[Vec<(Name, u32)>]) -> String {
    let mut all: BTreeMap<&Name, Use> = BTreeMap::new();
    for list in lists {
        let sum: f64 = list.iter().map(|(_, n)| f64::from(*n)).sum();
        for (name, count) in list {
            let u = all.entry(name).or_default();
            u.apps += 1;
            u.weight += f64::from(*count) / sum;
        }
    }
    let mut all: Vec<(&Name, Use)> = all.into_iter().collect();
    all.sort_by(|a, b| b.1.weight.total_cmp(&a.1.weight).then(a.0.cmp(b.0)));
    let (mut covered, limit) = (0.0, lists.len() as f64 * COVERED);
    all.retain(|(name, u)| {
        covered += u.weight;
        // A static initializer runs once.
        covered - u.weight < limit && !name.1.starts_with("<clinit>")
    });
    let mut out = format!(
        "# Methods of the platform that apps use, from {} apps. Made by `cargo xtask profile`, do not change it by hand.\n",
        lists.len()
    );
    let mut above = f64::INFINITY;
    for least in GROUPS {
        let part = |u: &Use| u.apps as f64 / lists.len() as f64;
        let mut group: Vec<&Name> =
            all.iter().filter(|(_, u)| (least..above).contains(&part(u))).map(|(n, _)| *n).collect();
        group.sort();
        let mut class = "";
        for name in group {
            if name.0 != class {
                class = &name.0;
                out += &format!("{class}\n");
            }
            out += &format!(" {}\n", name.1);
        }
        above = least;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_methods_of_most_apps_come_first() {
        let one = read("La/B;\n 90 both()V\n 9 <clinit>()V\n 1 rare()V\nLa/C;\n 100 mine(I)V\n");
        assert_eq!(one[0], (("La/B;".to_owned(), "both()V".to_owned()), 90));
        let text = choose(&[
            one,
            read("La/B;\n 100 both()V\n"),
            read("La/B;\n 1 both()V\n"),
            read("La/B;\n 7 both()V\n"),
        ]);
        let lines: Vec<&str> = text.lines().skip(1).collect();
        assert_eq!(lines, ["La/B;", " both()V", "La/C;", " mine(I)V"]);
    }
}
