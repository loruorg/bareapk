//! Runs the programs of `tests/fixtures/java` and compares what they print with the JVM: by the interpreter alone, with the
//! compiler as in normal use, with all methods or half of them compiled before their first call, with code for a part of the
//! platform that was made ahead of time, with collections all the time that also free most code, and with a start image.
//!
//! `cargo xtask java-fixtures` makes the files. `BAREAPK_IMAGE` names the platform image, and `BAREAPK_PROGRAMS=Name,Other`
//! picks programs.

use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bareapk_jit::ahead::Made;
use bareapk_jit::{Options as Jit, Refused, Report};
use bareapk_vm::compiled::ahead::Part;
use bareapk_vm::image::steps::Step;
use bareapk_vm::{Env, Options, Ref, StartImages, Thrown, Vm};

mod common;
use common::{Printed, registry, session};

/// Who runs the code.
#[derive(Default)]
struct Mode {
    jit: Option<Jit>,
    /// Methods for the file with code are chosen by this number.
    ahead: Option<usize>,
    /// Gets the classes that the programs use.
    used: Option<Mutex<Vec<String>>>,
    /// The folder with the start image that each session must use.
    start_images: Option<StartImages>,
    /// The folder with the image of the programs. Each session must use it.
    app_images: Option<PathBuf>,
    /// Gets what a maker needs to make it.
    plans: Option<Mutex<Vec<(String, PathBuf)>>>,
    /// A thread collects garbage all the time, and the process keeps little code.
    is_harried: bool,
    /// The runtime falls asleep all the time.
    is_drowsy: bool,
    /// If there are names, only these programs run.
    only: &'static [&'static str],
}

type Failed = Box<dyn std::error::Error>;

/// A name for a file that nobody else has.
fn temporary() -> PathBuf {
    static FILES: AtomicUsize = AtomicUsize::new(0);
    let name = format!("bareapk-ahead-{}-{}", std::process::id(), FILES.fetch_add(1, Relaxed));
    std::env::temp_dir().join(name)
}

/// Lets the runtime use a file with code that `make` writes, and deletes the file.
fn use_code(
    env: &Env,
    part: Part,
    make: impl FnOnce(&Path, &[u8; 32]) -> Result<Made, Refused>,
) -> Result<Made, Failed> {
    let (path, key) = (temporary(), [part as u8 + 1; 32]);
    let made = make(&path, &key)?;
    let mapped = env.vm().map_ahead(part, &path, &key, Some(made.name));
    std::fs::remove_file(&path)?;
    mapped?;
    env.vm().enter_ahead(part);
    assert!(made.refused.is_empty(), "{made:?}");
    Ok(made)
}

/// Makes files with the code of some methods of the platform, one as for the platform and one as for an app, and lets the
/// runtime use them.
fn make_ahead(env: &Env, seed: usize) -> Result<(), Failed> {
    const ONE_OF: usize = 4;
    let all = env.vm().linked_methods();
    for (n, part) in [Part::Platform, Part::App].into_iter().enumerate() {
        let some: Vec<_> = all.iter().copied().skip((seed + n) % ONE_OF).step_by(ONE_OF - n).collect();
        bareapk_jit::ahead::prepare(env, &some);
        let made = use_code(env, part, |path, key| bareapk_jit::ahead::make(env, part, &some, path, key))?;
        assert!(made.methods == some.len() && some.len() > 500, "{made:?}");
    }
    Ok(())
}

/// Ends the threads that a program has left. Each of them would keep the memory and the files of the runtime.
struct Over(Option<Arc<Vm>>);

impl Drop for Over {
    fn drop(&mut self) {
        // After a panic nobody knows what state it is in.
        if let Some(vm) = self.0.take().filter(|_| !std::thread::panicking()) {
            vm.end_threads().unwrap();
        }
    }
}

/// Runs one program in a runtime of its own. Several run in this process at the same time.
fn run(image: &Path, programs: &Path, name: &str, mode: &Mode) -> Result<String, String> {
    let out = Printed::default();
    let os = session(image, programs, &out).map_err(|e| e.message().to_string())?;
    let mut options = Options::new(image, os);
    // Machine code can keep a dead object until its method ends. With all methods compiled, that is also true for a `main`
    // that has just used up all memory.
    let is_eager = mode.jit.as_ref().is_some_and(|j| j.wait);
    options.heap_max = if is_eager { 768 << 20 } else { 256 << 20 };
    options.class_path = "/data/app/test/programs.dex".into();
    options.properties = vec![("java.io.tmpdir".into(), "/tmp".into())];
    options.start_images = mode.start_images.clone();
    options.app_images = mode.app_images.clone();
    // This comes after the main thread has left the runtime, because it is dropped last.
    let mut over = Over(None);
    let env = Vm::start(options, registry()).map_err(|e| e.to_string())?;
    over.0 = Some(env.vm().clone());
    if mode.start_images.is_some() != env.vm().has_start_image() {
        return Err("\nmissing: the start image".into());
    }
    if mode.start_images.is_some() {
        assert_eq!(["charset", "random"].map(|step| env.vm().is_done_ahead(step)), [true, false]);
    }
    if let Some(seed) = mode.ahead {
        make_ahead(&env, seed).map_err(|e| e.to_string())?;
    }
    // A method that the compiler cannot do stays with the interpreter, so the output alone does not show a mistake.
    let broken: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut keeper = None;
    if let Some(jit) = &mode.jit {
        let (list, next) = (broken.clone(), jit.report.clone());
        let report = move |r: Report| {
            if let Err(Refused::Failed(why)) = &r.result
                && why.contains("panicked")
            {
                list.lock().unwrap().push(r.method.clone());
            }
            if let Some(next) = &next {
                next(r);
            }
        };
        let jit = Jit { report: Some(Arc::new(report)), ..jit.clone() };
        keeper = Some(bareapk_jit::install(env.vm(), jit).map_err(|e| e.to_string())?);
    }
    let harrier = mode.is_harried.then(|| Harrier::start(env.vm()));
    let lullaby = mode.is_drowsy.then(|| Lullaby::start(env.vm()));
    let result = loader(&env).and_then(|l| call_main(&env, l, name));
    let uncaught = result.err().map(|t| env.describe(env.catch(t)));
    if uncaught.is_none() {
        env.vm().wait_for_threads(&env);
    }
    // Their threads stop this one for a collection, so it must not wait for them while it runs.
    env.blocking(|| drop((harrier, lullaby)));
    if let Some(text) = uncaught {
        return Err(format!("{}\nuncaught {text}", out.text()));
    }
    // Far fewer than each program with many of them makes.
    if env.vm().native_objects() > 300_000 {
        return Err(format!("\nmissing: the end of native objects {:?}", env.vm().native_kinds()));
    }
    if let Some(used) = &mode.used {
        used.lock().unwrap().push(env.vm().used_classes());
    }
    match &mode.plans {
        Some(plans) => {
            let methods = || keeper.map(|k| k.notes_of_start(&env)).unwrap_or_default();
            plans.lock().unwrap().extend(env.vm().plan_app_image(&env, 1, false, methods));
        }
        None if mode.app_images.is_some() && env.vm().app_classes_used() == 0 => {
            return Err("\nmissing: the image of the app".into());
        }
        None => {}
    }
    let broken = std::mem::take(&mut *broken.lock().unwrap());
    if !broken.is_empty() {
        return Err(format!("\nmissing: machine code of {}", broken.join(", ")));
    }
    let missing: Vec<String> = env.vm().missing().into_iter().map(|(n, _)| n).collect();
    if missing.is_empty() {
        Ok(out.text())
    } else {
        Err(format!("{}\nmissing: {}", out.text(), missing.join("\nmissing: ")))
    }
}

/// For work beside a program. A panic there means that the heap can be damaged. The program would go on and crash at another
/// place, and nobody would see the message. So the process ends with it.
fn or_end(work: impl FnOnce()) {
    let Err(why) = catch_panic(work) else { return };
    // `eprintln` keeps the text back until the test is over.
    let _ = writeln!(std::io::stderr(), "beside the program: {why}");
    std::process::abort();
}

fn catch_panic<R>(work: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|why| {
        let text = why.downcast_ref::<String>().map(String::as_str).or(why.downcast_ref::<&str>().copied());
        format!("panic: {}", text.unwrap_or("no text"))
    })
}

/// What a [`Harrier`] does again and again.
type Again = Box<dyn FnMut(&Arc<Vm>) + Send>;

/// Collects garbage and gives free pages back all the time until it is dropped.
struct Harrier {
    is_done: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Harrier {
    fn start(vm: &Arc<Vm>) -> Harrier {
        const CODE: usize = 1 << 20;
        vm.limit_code(CODE);
        vm.check_collections();
        let is_done = Arc::new(AtomicBool::new(false));
        let again = |mut work: Again| {
            let (vm, done) = (vm.clone(), is_done.clone());
            std::thread::spawn(move || {
                let mut last = Duration::ZERO;
                while !done.load(Relaxed) {
                    // The program gets at least half of the time. With less, a thread that wakes up can wait for seconds until
                    // it runs, and programs that wait for a time fail.
                    std::thread::sleep(last.max(Duration::from_millis(3)));
                    let start = Instant::now();
                    or_end(|| work(&vm));
                    last = start.elapsed();
                }
            })
        };
        let mut round = 0;
        let collect = move |vm: &Arc<Vm>| {
            let env = vm.attach("harrier", true).unwrap();
            if round % 4 == 0 {
                env.collect_garbage()
            } else {
                env.collect_new_garbage()
            }
            round += 1;
        };
        let threads = vec![again(Box::new(collect)), again(Box::new(|vm| vm.trim_heap()))];
        Harrier { is_done, threads }
    }
}

impl Drop for Harrier {
    fn drop(&mut self) {
        self.is_done.store(true, Relaxed);
        self.threads.drain(..).for_each(|t| t.join().unwrap());
    }
}

/// Puts the runtime to sleep all the time until it is dropped.
struct Lullaby {
    is_done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// How often a runtime has slept.
static SLEEPS: AtomicUsize = AtomicUsize::new(0);
/// Bytes that were packed without a sleep.
static PACKED: AtomicUsize = AtomicUsize::new(0);

impl Lullaby {
    fn start(vm: &Arc<Vm>) -> Lullaby {
        let is_done = Arc::new(AtomicBool::new(false));
        let (vm, done) = (vm.clone(), is_done.clone());
        let work = move || {
            // The program gets three quarters of the time.
            let (mut pause, mut rounds) = (Duration::from_millis(5), 0);
            while !done.load(Relaxed) {
                std::thread::sleep(pause);
                let start = Instant::now();
                let woken = || _ = SLEEPS.fetch_add(1, Relaxed);
                if let Some((before, after)) = vm.sleep(woken) {
                    assert!(after < before);
                }
                // An app that never stops is packed while it works. The steps take much longer than a sleep.
                if rounds % 3 == 2 {
                    let (before, after) = vm.pack_in_steps();
                    assert!(after <= before);
                    PACKED.fetch_add(before - after, Relaxed);
                }
                rounds += 1;
                pause = (start.elapsed() * 3).max(Duration::from_millis(5));
            }
        };
        Lullaby { is_done, thread: Some(std::thread::spawn(|| or_end(work))) }
    }
}

impl Drop for Lullaby {
    fn drop(&mut self) {
        self.is_done.store(true, Relaxed);
        self.thread.take().into_iter().for_each(|t| t.join().unwrap());
    }
}

/// A class loader for the programs.
fn loader(env: &Env) -> Result<Ref, Thrown> {
    let boot: Ref =
        env.call_static("java/lang/BootClassLoader", "getInstance", "()Ljava/lang/BootClassLoader;", ())?;
    env.new_object(
        "dalvik/system/PathClassLoader",
        "(Ljava/lang/String;Ljava/lang/ClassLoader;)V",
        (env.new_string("/data/app/test/programs.dex")?, boot),
    )
}

fn call_main(env: &Env, loader: Ref, name: &str) -> Result<(), Thrown> {
    let thread: Ref = env.call_static("java/lang/Thread", "currentThread", "()Ljava/lang/Thread;", ())?;
    env.call::<()>(thread, "setContextClassLoader", "(Ljava/lang/ClassLoader;)V", (loader,))?;
    let class = env.find_class_in(loader, name)?;
    let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
    env.invoke(main, Ref::NULL, (env.new_string_array::<&str>(&[])?,))
}

/// The first lines that differ.
fn difference(want: &str, got: &str) -> String {
    let mut out = String::new();
    let (mut a, mut b) = (want.lines(), got.lines());
    let (mut number, mut shown) = (0, 0);
    loop {
        number += 1;
        match (a.next(), b.next()) {
            (None, None) => return out,
            (x, y) if x == y => {}
            (x, y) => {
                shown += 1;
                if shown > 12 {
                    return out + "  ...\n";
                }
                let show = |l: Option<&str>| l.unwrap_or("(end)").chars().take(300).collect::<String>();
                out += &format!("  line {number}\n    want: {}\n    got:  {}\n", show(x), show(y));
            }
        }
    }
}

/// The start of an exception and of each of its causes, and what is missing.
fn shorten(text: &str) -> String {
    let start = text.find("\nuncaught ").or(text.find("\nmissing: ")).map_or(0, |i| i + 1);
    let mut out = String::new();
    let mut left = 0;
    for line in text[start..].lines() {
        if !line.starts_with('\t') {
            left = 9;
        }
        if left > 0 {
            out += &format!("  {line}\n");
            left -= 1;
        }
    }
    out
}

struct Outcome {
    name: String,
    time: Duration,
    problem: Option<String>,
}

/// Lets a program that ends with an access violation say where. Unix systems leave a file for a debugger, Windows nothing.
#[cfg(windows)]
fn report_faults() {
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
    unsafe extern "system" fn report(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes a record that lives as long as this call.
        let record = unsafe { &*(*info).ExceptionRecord };
        let place = record.ExceptionInformation[1];
        eprintln!("fault {:#x} at {:?} for {place:#x}", record.ExceptionCode, record.ExceptionAddress);
        eprintln!("{}", std::backtrace::Backtrace::force_capture());
        // The program ends as it would without this function.
        0
    }
    // SAFETY: the function stays as long as the program.
    unsafe { SetUnhandledExceptionFilter(Some(report)) };
}

fn run_all(image: &Path, folder: &Path, names: &[String], mode: &Mode) -> Vec<Outcome> {
    #[cfg(windows)]
    report_faults();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Outcome>> = Mutex::default();
    let work = || {
        while let Some(name) = names.get(next.fetch_add(1, Relaxed)) {
            let want = std::fs::read_to_string(folder.join(format!("{name}.expected"))).unwrap();
            let start = Instant::now();
            // The name of the program must be in the message.
            let result = catch_panic(|| run(image, folder, name, mode)).and_then(|r| r);
            let problem = match result {
                Ok(got) if got == want => None,
                Ok(got) => Some(difference(&want, &got)),
                Err(text) => Some(shorten(&text)),
            };
            results.lock().unwrap().push(Outcome { name: name.clone(), time: start.elapsed(), problem });
        }
    };
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)).min(12);
    std::thread::scope(|s| {
        for _ in 0..threads {
            // Main threads need the stack that they have on a phone.
            std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, work).unwrap();
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by(|a, b| a.name.cmp(&b.name));
    results
}

/// The tests use all processors, so one waits for the other.
static ONE: Mutex<()> = Mutex::new(());

#[test]
fn interpreter() {
    check("interpreter", &Mode::default());
}

#[test]
fn compiler() {
    check("compiler", &Mode { jit: Some(Jit::default()), ..Mode::default() });
}

#[test]
fn everything_compiled() {
    check("everything compiled", &Mode { jit: Some(Jit::eager()), ..Mode::default() });
}

#[test]
fn half_compiled() {
    let seed = std::process::id();
    check(&format!("half compiled, seed {seed}"), &Mode { jit: Some(Jit::random(seed)), ..Mode::default() });
}

#[test]
fn made_ahead() {
    let seed = std::process::id() as usize;
    check(
        &format!("made ahead, seed {seed}"),
        &Mode { jit: Some(Jit::default()), ahead: Some(seed), ..Mode::default() },
    );
}

/// Makes one image with what any of the programs has used.
fn make_app_image(options: &Options, plans: Vec<(String, PathBuf)>, folder: &Path) {
    let to = plans[0].1.clone();
    assert!(plans.iter().all(|p| p.1 == to), "all programs are in one file");
    // The lines come in groups: where the files are, classes and strings, and then methods below their classes.
    let split = |plan: &str| {
        let (facts, methods) = plan.split_once("\nmethods\n").unwrap();
        (facts.to_owned(), methods.to_owned())
    };
    let (facts, methods): (Vec<_>, Vec<_>) = plans.iter().map(|p| split(&p.0)).unzip();
    let mut seen = std::collections::HashSet::new();
    let facts: Vec<&str> = facts.iter().flat_map(|f| f.lines()).filter(|l| seen.insert(*l)).collect();
    let plan = format!("{}\nmethods\n{}", facts.join("\n"), methods.concat());
    std::fs::create_dir_all(folder).unwrap();
    let code = |env: &Env, loader: Ref, list: &str, path: &Path, key: &[u8; 32]| {
        let find = |name: &str| env.link_class(loader, name);
        let made = bareapk_jit::ahead::make_kept(env, &find, list, path, key);
        made.map(|made| Some(made.name)).map_err(|e| e.to_string())
    };
    let start = Instant::now();
    let made =
        bareapk_vm::image::app_make::make_app_image(options, registry(), &plan, &to, Some(&code)).unwrap();
    eprintln!("{} classes, {} strings of the programs in {:?}", made.classes, made.strings, start.elapsed());
    assert!(made.classes > 100 && made.strings > 100, "{made:?}");
}

/// The first one is the same in each session, and the other one needs random numbers.
const STEPS: &[Step] = &[
    Step {
        name: "charset",
        run: |env| {
            let name = env.new_string("UTF-16BE")?;
            env.call_static::<Ref>(
                "java/nio/charset/Charset",
                "forName",
                "(Ljava/lang/String;)Ljava/nio/charset/Charset;",
                (name,),
            )
            .map(drop)
        },
    },
    Step {
        name: "random",
        run: |env| env.call_static::<Ref>("java/util/UUID", "randomUUID", "()Ljava/util/UUID;", ()).map(drop),
    },
];

/// Deletes a folder at the end, also when a test fails.
struct Deleted(PathBuf);

impl Drop for Deleted {
    fn drop(&mut self) {
        // A folder that stays is no reason for a panic in a test that fails already.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The start image with what the programs use, and the image of the programs.
struct Images {
    _folder: Deleted,
    start: StartImages,
    classes: PathBuf,
}

impl Images {
    /// Runs all programs twice for it, without a start image and then with one. None without a platform.
    fn make() -> Option<Images> {
        let mut mode = Mode { used: Some(Mutex::default()), ..Mode::default() };
        let image = check("without a start image", &mode)?;
        let folder = std::env::temp_dir().join(format!("bareapk-start-{}", std::process::id()));
        let _folder = Deleted(folder.clone());
        let list = mode.used.take().unwrap().into_inner().unwrap().concat();
        let start = StartImages { folder: folder.clone(), target: String::new() };
        let mut options = Options::new(&image, bareapk_vm::plain_os(&image, Vec::new()).unwrap());
        options.start_images = Some(start.clone());
        let made = bareapk_vm::image::make::make(&options, registry, &list, STEPS, None).unwrap().unwrap();
        eprintln!("{} classes, {} started, {} refused", made.classes, made.started, made.refused.len());
        let images = Images { _folder, start, classes: folder.join("app") };
        // Nothing is compiled, but the plans have the methods that ran often.
        mode = Mode { plans: Some(Mutex::default()), ..images.mode(Some(Jit::count())) };
        check("start image", &mode);
        make_app_image(&options, mode.plans.take().unwrap().into_inner().unwrap(), &images.classes);
        assert!(made.started * 2 > made.classes, "most initializers run ahead of time: {:#?}", made.refused);
        Some(images)
    }

    fn mode(&self, jit: Option<Jit>) -> Mode {
        let (start_images, app_images) = (Some(self.start.clone()), Some(self.classes.clone()));
        Mode { jit, start_images, app_images, ..Mode::default() }
    }
}

/// The image has all classes of the platform that the programs use, started as far as that is possible ahead of time.
#[test]
fn start_image() {
    let Some(images) = Images::make() else { return };
    // Pages that the session has not changed stay those of the files while it sleeps.
    let mode = Mode { is_drowsy: true, ..images.mode(Some(Jit::default())) };
    check("start image, image of the programs, compiler and short sleeps", &mode);
    let mode = Mode { is_harried: true, ..images.mode(Some(Jit::random(std::process::id()))) };
    check("start image and collections all the time", &mode);
}

/// Runs the programs with the images in all modes until one fails, to find what happens rarely.
#[test]
#[ignore = "it ends only when a program fails"]
fn images_for_hours() {
    let Some(images) = Images::make() else { return };
    let mut seed = std::process::id();
    loop {
        let jits = [None, Some(Jit::default()), Some(Jit::random(seed)), Some(Jit::eager())];
        for (n, jit) in jits.into_iter().enumerate() {
            for (is_harried, is_drowsy) in [(false, false), (true, false), (false, true)] {
                let mode = Mode { is_harried, is_drowsy, ..images.mode(jit.clone()) };
                check(&format!("compiler {n}, seed {seed}, harried {is_harried}, drowsy {is_drowsy}"), &mode);
            }
        }
        seed = seed.wrapping_add(1);
    }
}

#[test]
fn harried() {
    let seed = std::process::id();
    let mode = Mode { jit: Some(Jit::random(seed)), is_harried: true, ..Mode::default() };
    check(&format!("harried, seed {seed}"), &mode);
}

/// The collector looks at objects while machine code gives them references. The program rarely meets the wrong moment, so the
/// test also looks if the code has a note for each reference.
#[test]
fn noted() {
    let texts: Arc<Mutex<Vec<String>>> = Arc::default();
    let all = texts.clone();
    let report = move |r: Report| {
        if r.result.is_ok() && r.method.starts_with("Notes.fill") {
            all.lock().unwrap().push(r.text);
        }
    };
    // The better code comes as soon as the first one has counted enough, and the program waits for it.
    let jit = Jit {
        explain: true,
        report: Some(Arc::new(report)),
        wait: true,
        young: 0,
        rounds: 1000,
        bytes: u32::MAX,
        ..Jit::default()
    };
    let only = &["Notes", "ShortLived"];
    if check("noted", &Mode { jit: Some(jit), is_harried: true, only, ..Mode::default() }).is_none() {
        return;
    }
    let texts = texts.lock().unwrap();
    // The first code for the method and for its loop, and then the better one.
    assert!(texts.len() > 2, "the better code did not come: {}", texts.len());
    for text in texts.iter() {
        // The only bytes that the method writes are notes.
        let notes = text.lines().filter(|l| l.contains("istore8") || l.contains("atomic_store")).count();
        assert!(notes >= 2, "{notes} notes for two references:\n{text}");
    }
}

/// A runtime can fall asleep at any moment, and nobody notices.
#[test]
fn drowsy() {
    check("drowsy", &Mode { jit: Some(Jit::default()), is_drowsy: true, ..Mode::default() });
    let (sleeps, faults) = (SLEEPS.load(Relaxed), Vm::sleep_faults());
    eprintln!("{sleeps} times asleep, {} MB packed while the programs ran", PACKED.load(Relaxed) >> 20);
    // `addr2line` finds the code: the number is a distance in this program.
    let place = Vm::last_sleep_fault();
    assert_eq!(
        faults, 0,
        "code outside of managed state has used memory, {place:#x} behind `last_sleep_fault`"
    );
    // Only Linux packs beside threads that work.
    let is_packed = PACKED.load(Relaxed) > 0 || !cfg!(target_os = "linux");
    assert!(sleeps > 100 && is_packed || !Vm::CAN_SLEEP || places().is_none());
}

/// What the compiler has made in a session, with all that it has learned, does the same in the file for the next one.
#[test]
fn kept() {
    const NAME: &str = "ShortLived";
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((image, folder)) = places() else { return };
    let out = Printed::default();
    let mut options = Options::new(&image, session(&image, &folder, &out).unwrap());
    options.class_path = "/data/app/test/programs.dex".into();
    let env = Vm::start(options, registry()).unwrap();
    let keeper =
        bareapk_jit::install(env.vm(), Jit { wait: true, young: 0, bytes: u32::MAX, ..Jit::default() })
            .unwrap();
    let want = std::fs::read_to_string(folder.join(format!("{NAME}.expected"))).unwrap();
    let loader = env.global(loader(&env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t)))));
    let run = || {
        out.0.lock().unwrap().clear();
        call_main(&env, loader.get(&env), NAME).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
        assert_eq!(out.text(), want);
    };
    run();
    assert!(keeper.has_news(&env));
    let notes = keeper.notes(&env);
    let find = |name: &str| env.link_class(loader.get(&env), name);
    let make = |path: &Path, key: &_| bareapk_jit::ahead::make_kept(&env, &find, &notes, path, key);
    let made = use_code(&env, Part::App, make).unwrap();
    assert!(made.methods > 30, "{made:?}");
    assert!(!keeper.has_news(&env));
    assert_eq!(keeper.notes(&env), notes);
    let seen = env.vm().seen_ahead(Part::App);
    assert!(
        seen.iter().any(|(_, calls)| calls.iter().any(|(_, classes)| !classes.is_empty())),
        "{}",
        seen.len()
    );
    run();
}

/// The platform image and the folder with the programs, if there is an image.
fn places() -> Option<(PathBuf, PathBuf)> {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let folder = target.join("fixtures/java");
    assert!(
        folder.join("programs.dex").exists(),
        "run `cargo xtask java-fixtures` first: {}",
        folder.display()
    );
    Some((image, folder))
}

/// Gives the folder with the platform, if there is one.
fn check(name: &str, mode: &Mode) -> Option<PathBuf> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (image, folder) = places()?;
    let wanted = std::env::var("BAREAPK_PROGRAMS").unwrap_or_default();
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".expected").map(String::from))
        .filter(|n| wanted.is_empty() || wanted.split(',').any(|w| w == n))
        .filter(|n| mode.only.is_empty() || mode.only.contains(&n.as_str()))
        .collect();
    names.sort();
    let mut results = run_all(&image, &folder, &names, mode);
    let failed: Vec<String> =
        results.iter().filter(|r| r.problem.is_some()).map(|r| r.name.clone()).collect();
    for r in &results {
        if let Some(problem) = &r.problem {
            eprintln!("{}:\n{problem}", r.name);
        }
    }
    results.sort_by_key(|r| std::cmp::Reverse(r.time));
    let slow: Vec<String> =
        results.iter().take(5).map(|r| format!("{} {:.1} s", r.name, r.time.as_secs_f32())).collect();
    eprintln!("{name}: {} programs, {} failed. Slowest: {}", results.len(), failed.len(), slow.join(", "));
    assert!(failed.is_empty(), "failed: {failed:?}");
    Some(image)
}
