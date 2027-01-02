//! Java test programs: one DEX file with all of them, and for each what the JVM of this computer prints.
//!
//! Each file `tests/fixtures/java/Name.java` has a class `Name` with a `main` method. The runtime must print the same
//! as the JVM. The result goes to `target/fixtures/java`: `programs.dex` and `Name.expected`. The source of the program `Wide`
//! is made here, because it is long and has nothing to read.

use std::error::Error;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// Options for the JVM, so that both sides have the same surroundings.
const JVM_OPTIONS: [&str; 9] = [
    "-Duser.language=en",
    "-Duser.country=US",
    "-Duser.timezone=UTC",
    "-Dfile.encoding=UTF-8",
    "-Dstdout.encoding=UTF-8",
    "-Dline.separator=\n",
    "-Xss2m",
    // Some programs fill the heap.
    "-Xmx256m",
    // Many of them start at once, and a file for measurements that two want gives a warning in the expected text.
    "-XX:-UsePerfData",
];

pub(crate) struct Tools {
    pub java: PathBuf,
    /// The newest `build-tools`.
    pub android: PathBuf,
    pub d8: PathBuf,
    pub platform: PathBuf,
}

impl Tools {
    pub fn find() -> Result<Tools> {
        let folder = |name: &str, what: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .ok_or_else(|| format!("{name} is not set. It names {what}"))
        };
        let sdk = folder("ANDROID_HOME", "an Android SDK with build-tools and platforms")?;
        let mut versions: Vec<PathBuf> =
            std::fs::read_dir(sdk.join("build-tools"))?.filter_map(|e| Some(e.ok()?.path())).collect();
        versions.sort();
        let tools = versions.pop().ok_or("the Android SDK has no build-tools")?;
        Ok(Tools {
            java: folder("JAVA_HOME", "a JDK")?.join("bin"),
            d8: tools.join("lib/d8.jar"),
            platform: sdk.join("platforms/android-34/android.jar"),
            android: tools,
        })
    }
}

pub(crate) fn execute(command: &mut Command) -> Result<Output> {
    let out = command.output().map_err(|e| format!("cannot run {}: {e}", command.get_program().display()))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{} failed:\n{text}", command.get_program().display()).into());
    }
    Ok(out)
}

/// Builds all programs. With names, only those run on the JVM again.
pub fn run(names: &[String]) -> std::result::Result<(), String> {
    build(names).map_err(|e| e.to_string())
}

fn build(names: &[String]) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join("fixtures/java");
    let classes = out.join("classes");
    let tools = Tools::find()?;
    let mut sources: Vec<PathBuf> = std::fs::read_dir(root.join("tests/fixtures/java"))?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "java"))
        .collect();
    if classes.exists() {
        std::fs::remove_dir_all(&classes)?;
    }
    std::fs::create_dir_all(&classes)?;
    let made = out.join("Wide.java");
    std::fs::write(&made, wide())?;
    sources.push(made);
    sources.sort();
    execute(
        Command::new(tools.java.join("javac"))
            .args(["-nowarn", "-g", "-parameters", "--release", "17", "-encoding", "UTF-8", "-d"])
            .arg(&classes)
            .args(&sources),
    )?;
    let programs: Vec<String> = sources
        .iter()
        .filter_map(|p| Some(p.file_stem()?.to_str()?.to_string()))
        .filter(|n| names.is_empty() || names.contains(n))
        .collect();
    // The two parts do not depend on each other.
    std::thread::scope(|s| {
        let dex = s.spawn(|| make_dex(&tools, &classes, &out));
        let expected = run_programs(&tools, &classes, &out, &programs);
        dex.join().map_err(|_| "the thread for d8 failed")??;
        expected
    })?;
    println!("{} programs in {}", programs.len(), out.display());
    Ok(())
}

/// A program with a class that has more static fields than a block of the heap has room for, such as the lists of resources of
/// large apps.
fn wide() -> String {
    let fields: Vec<String> = (0..9000).map(|i| format!("v{i}={i}")).collect();
    let fields = fields.join(",");
    format!(
        "public class Wide {{
    static class Many {{ static final int {fields}; static int own = 7; }}
    static class Below extends Many {{ static int more = 8; }}
    public static void main(String[] args) throws Exception {{
        int count = 0; long sum = 0;
        for (java.lang.reflect.Field f : Many.class.getDeclaredFields()) {{
            if (f.getName().startsWith(\"v\")) {{ count++; sum += f.getInt(null); }}
        }}
        byte[][] kept = new byte[64][];
        for (int i = 0; i < 4000; i++) kept[i % 64] = new byte[10_000];
        System.gc();
        Class<?> parent = new Below().getClass().getSuperclass();
        System.out.println(count + \" \" + sum + \" \" + parent.getSimpleName() + \" \" + Many.own + Below.more + \" \" + kept.length);
    }}
}}
"
    )
}

pub(crate) fn class_files(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in std::fs::read_dir(folder)? {
        let path = e?.path();
        if path.is_dir() {
            class_files(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "class") {
            found.push(path);
        }
    }
    Ok(())
}

/// Makes `programs.dex` in `out` from the classes of a folder.
pub(crate) fn make_dex(tools: &Tools, classes: &Path, out: &Path) -> Result<()> {
    let mut files = Vec::new();
    class_files(classes, &mut files)?;
    let made = out.join("dex");
    std::fs::create_dir_all(&made)?;
    execute(
        Command::new(tools.java.join("java"))
            .arg("-cp")
            .arg(&tools.d8)
            .args(["com.android.tools.r8.D8", "--debug", "--min-api", "34", "--lib"])
            .arg(&tools.platform)
            .arg("--output")
            .arg(&made)
            .args(&files),
    )?;
    std::fs::rename(made.join("classes.dex"), out.join("programs.dex"))?;
    Ok(())
}

/// Far more than any program needs. One that waits for ever would stop the build.
const LIMIT: Duration = Duration::from_secs(120);

/// Writes what a program prints to a file, if the program ends well and in time.
fn run_program(command: &mut Command, to: &Path) -> Result<()> {
    let (printed, errors) = (to.with_extension("printed"), to.with_extension("errors"));
    let mut child = command.stdout(File::create(&printed)?).stderr(File::create(&errors)?).spawn()?;
    let end = Instant::now() + LIMIT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() > end {
            child.kill()?;
            child.wait()?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let text = String::from_utf8_lossy(&std::fs::read(&errors)?).into_owned();
    std::fs::remove_file(&errors)?;
    match status {
        Some(s) if s.success() => Ok(std::fs::rename(&printed, to)?),
        Some(s) => Err(format!("ended with {s}:\n{text}").into()),
        None => Err(format!("did not end within {} seconds:\n{text}", LIMIT.as_secs()).into()),
    }
}

/// Runs each program on the JVM, several at a time.
fn run_programs(tools: &Tools, classes: &Path, out: &Path, programs: &[String]) -> Result<()> {
    let next = AtomicUsize::new(0);
    let failed: Mutex<Vec<String>> = Mutex::default();
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(name) = programs.get(next.fetch_add(1, Relaxed)) {
                    let mut command = Command::new(tools.java.join("java"));
                    command.args(JVM_OPTIONS).arg("-cp").arg(classes).arg(name);
                    if let Err(e) = run_program(&mut command, &out.join(format!("{name}.expected"))) {
                        failed.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{name}: {e}"));
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap_or_else(|e| e.into_inner());
    if failed.is_empty() { Ok(()) } else { Err(failed.join("\n").into()) }
}
